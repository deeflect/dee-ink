//! Zero-dependency `no_std` deterministic JSON serializer following `FRAMEWORK.md`.
//! Always emits `"ok": true/false`, includes `"code"` on errors, emits zero `null`s,
//! and avoids `core::fmt::float` to keep the `wasm32` binary well under 20 KiB gzipped.

use alloc::string::String;

use crate::mp4::{FaststartError, RelocateReport, SampleShift, TopBox};

pub fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str("\\u00");
                let v = c as u8;
                const HEX: &[u8; 16] = b"0123456789abcdef";
                out.push(HEX[(v >> 4) as usize] as char);
                out.push(HEX[(v & 0x0f) as usize] as char);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn push_u64(out: &mut String, mut v: u64) {
    if v == 0 {
        out.push('0');
        return;
    }
    let mut tmp = [0u8; 20];
    let mut n = 0usize;
    while v > 0 {
        tmp[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
    }
    while n > 0 {
        n -= 1;
        out.push(tmp[n] as char);
    }
}

pub fn push_bool(out: &mut String, b: bool) {
    out.push_str(if b { "true" } else { "false" });
}

/// Formats an integer scaled by 100 (e.g. `12345` -> `123.45`).
pub fn push_scaled_100(out: &mut String, v: u64) {
    push_u64(out, v / 100);
    out.push('.');
    let frac = v % 100;
    out.push((b'0' + (frac / 10) as u8) as char);
    out.push((b'0' + (frac % 10) as u8) as char);
}

fn push_top_boxes(out: &mut String, boxes: &[TopBox]) {
    out.push('[');
    for (i, b) in boxes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"tag\":");
        push_json_str(out, &b.tag_str());
        out.push_str(",\"offset\":");
        push_u64(out, b.offset);
        out.push_str(",\"size\":");
        push_u64(out, b.size);
        out.push_str(",\"header_len\":");
        push_u64(out, b.header_len);
        out.push_str(",\"largesize\":");
        push_bool(out, b.largesize);
        out.push_str(",\"category\":");
        push_json_str(out, b.category());
        out.push('}');
    }
    out.push(']');
}

fn push_sample_shifts(out: &mut String, shifts: &[SampleShift]) {
    out.push('[');
    for (i, s) in shifts.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"track\":");
        push_u64(out, s.track_index as u64);
        out.push_str(",\"atom\":");
        push_json_str(out, s.atom);
        out.push_str(",\"entry\":");
        push_u64(out, s.entry_index as u64);
        out.push_str(",\"before\":");
        push_u64(out, s.before);
        out.push_str(",\"after\":");
        push_u64(out, s.after);
        out.push('}');
    }
    out.push(']');
}

pub fn error_json(code: &str, message: &str) -> String {
    let mut out = String::with_capacity(64 + code.len() + message.len());
    out.push_str("{\"ok\":false,\"code\":");
    push_json_str(&mut out, code);
    out.push_str(",\"error\":");
    push_json_str(&mut out, message);
    out.push('}');
    out
}

pub fn faststart_error_json(err: &FaststartError) -> String {
    error_json(err.code, &err.message)
}

pub fn report_to_json(rep: &RelocateReport) -> String {
    let mut out = String::with_capacity(1024);
    out.push_str("{\"ok\":true,\"item\":{");
    out.push_str("\"status\":");
    push_json_str(&mut out, rep.status.as_str());
    out.push_str(",\"faststart_before\":");
    push_bool(&mut out, rep.faststart_before);
    out.push_str(",\"faststart_after\":");
    push_bool(&mut out, rep.faststart_after);
    out.push_str(",\"fragmented\":");
    push_bool(&mut out, rep.fragmented);
    out.push_str(",\"input_bytes\":");
    push_u64(&mut out, rep.input_bytes);
    out.push_str(",\"output_bytes\":");
    push_u64(&mut out, rep.output_bytes);
    out.push_str(",\"moov_old_offset\":");
    push_u64(&mut out, rep.moov_old_offset);
    out.push_str(",\"moov_new_offset\":");
    push_u64(&mut out, rep.moov_new_offset);
    out.push_str(",\"moov_bytes\":");
    push_u64(&mut out, rep.moov_bytes);
    out.push_str(",\"mdat_old_offset\":");
    push_u64(&mut out, rep.mdat_old_offset);
    out.push_str(",\"mdat_new_offset\":");
    push_u64(&mut out, rep.mdat_new_offset);
    out.push_str(",\"mdat_box_bytes\":");
    push_u64(&mut out, rep.mdat_box_bytes);
    out.push_str(",\"mdat_payload_bytes\":");
    push_u64(&mut out, rep.mdat_payload_bytes);
    out.push_str(",\"mdat_count\":");
    push_u64(&mut out, rep.mdat_count as u64);
    out.push_str(",\"offset_delta\":");
    push_u64(&mut out, rep.offset_delta);
    out.push_str(",\"seek_overhead_saved_bytes\":");
    push_u64(&mut out, rep.seek_overhead_saved_bytes);
    out.push_str(",\"tracks_found\":");
    push_u64(&mut out, rep.tracks_found as u64);
    out.push_str(",\"stco_atoms_patched\":");
    push_u64(&mut out, rep.stco_atoms_patched as u64);
    out.push_str(",\"stco_entries_patched\":");
    push_u64(&mut out, rep.stco_entries_patched);
    out.push_str(",\"co64_atoms_patched\":");
    push_u64(&mut out, rep.co64_atoms_patched as u64);
    out.push_str(",\"co64_entries_patched\":");
    push_u64(&mut out, rep.co64_entries_patched);
    out.push_str(",\"mdat_sha256_before\":");
    push_json_str(&mut out, &rep.mdat_sha256_before);
    out.push_str(",\"mdat_sha256_after\":");
    push_json_str(&mut out, &rep.mdat_sha256_after);
    out.push_str(",\"mdat_verified\":");
    push_bool(&mut out, rep.mdat_verified);
    out.push_str(",\"note\":");
    push_json_str(&mut out, &rep.note);
    out.push_str(",\"sample_shifts\":");
    push_sample_shifts(&mut out, &rep.sample_shifts);
    out.push_str(",\"atoms_before\":");
    push_top_boxes(&mut out, &rep.atoms_before);
    out.push_str(",\"atoms_after\":");
    push_top_boxes(&mut out, &rep.atoms_after);
    out.push_str("}}");
    out
}
