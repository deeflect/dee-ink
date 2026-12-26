//! Pure-Rust zero-dependency ISO-BMFF (MP4 / M4V / M4A / MOV) `faststart` relocator.
//!
//! Relocates `moov` immediately after `ftyp` (or offset 0 when no `ftyp` precedes `mdat`),
//! patches every 32-bit `stco` (with strict `u32::MAX` >4 GiB overflow guard) and 64-bit
//! `co64` chunk offset across all tracks (`moov -> trak -> mdia -> minf -> stbl`),
//! detects fragmented (`moof`/`mvex`) and already-`faststart` containers as safe no-ops,
//! and proves bit-exact `mdat` payload conservation via streaming FIPS 180-4 SHA-256.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::sha256::Sha256;

pub const MAX_TOP_BOXES: usize = 4096;
pub const MAX_MOOV_BYTES: u64 = 256 * 1024 * 1024; // 256 MiB safety cap
const MAX_SAMPLE_SHIFTS: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FaststartError {
    pub code: &'static str,
    pub message: String,
}

impl FaststartError {
    pub fn new(code: &'static str, msg: impl Into<String>) -> Self {
        Self {
            code,
            message: msg.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelocateStatus {
    Relocated,
    AlreadyFaststart,
    FragmentedNoOp,
    NoMdatNoOp,
}

impl RelocateStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Relocated => "relocated",
            Self::AlreadyFaststart => "already_faststart",
            Self::FragmentedNoOp => "fragmented_noop",
            Self::NoMdatNoOp => "no_mdat_noop",
        }
    }

    pub fn is_faststart_after(self) -> bool {
        matches!(
            self,
            Self::Relocated | Self::AlreadyFaststart | Self::FragmentedNoOp | Self::NoMdatNoOp
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopBox {
    pub tag: [u8; 4],
    pub offset: u64,
    pub size: u64,
    pub header_len: u64,
    pub largesize: bool,
    pub to_eof: bool,
}

impl TopBox {
    pub fn tag_str(&self) -> String {
        tag_to_string(self.tag)
    }

    pub fn category(&self) -> &'static str {
        box_category(&self.tag)
    }

    pub fn payload_offset(&self) -> u64 {
        self.offset.saturating_add(self.header_len)
    }

    pub fn payload_len(&self) -> u64 {
        self.size.saturating_sub(self.header_len)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SampleShift {
    pub track_index: u32,
    pub atom: &'static str, // "stco" or "co64"
    pub entry_index: u32,
    pub before: u64,
    pub after: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelocateReport {
    pub status: RelocateStatus,
    pub faststart_before: bool,
    pub faststart_after: bool,
    pub fragmented: bool,
    pub input_bytes: u64,
    pub output_bytes: u64,
    pub moov_old_offset: u64,
    pub moov_new_offset: u64,
    pub moov_bytes: u64,
    pub mdat_old_offset: u64,
    pub mdat_new_offset: u64,
    pub mdat_box_bytes: u64,
    pub mdat_payload_bytes: u64,
    pub mdat_count: u32,
    pub offset_delta: u64,
    pub seek_overhead_saved_bytes: u64,
    pub tracks_found: u32,
    pub stco_atoms_patched: u32,
    pub stco_entries_patched: u64,
    pub co64_atoms_patched: u32,
    pub co64_entries_patched: u64,
    pub sample_shifts: Vec<SampleShift>,
    pub atoms_before: Vec<TopBox>,
    pub atoms_after: Vec<TopBox>,
    pub mdat_sha256_before: String,
    pub mdat_sha256_after: String,
    pub mdat_verified: bool,
    pub note: String,
}

/// Random-access binary media source shared by `no_std` WASM (`SliceSource`) and native CLI (`FileSource`).
pub trait BoxSource {
    fn len(&self) -> u64;
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> bool;
}

pub struct SliceSource<'a>(pub &'a [u8]);

impl<'a> BoxSource for SliceSource<'a> {
    #[inline]
    fn len(&self) -> u64 {
        self.0.len() as u64
    }

    #[inline]
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> bool {
        let Ok(start) = usize::try_from(offset) else {
            return false;
        };
        let Some(end) = start.checked_add(buf.len()) else {
            return false;
        };
        if end > self.0.len() {
            return false;
        }
        buf.copy_from_slice(&self.0[start..end]);
        true
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub struct FileSource {
    file: std::fs::File,
    len: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl FileSource {
    pub fn from_file(file: std::fs::File) -> Result<Self, FaststartError> {
        let meta = file
            .metadata()
            .map_err(|_| FaststartError::new("IO_STAT_FAILED", "Failed to stat input file"))?;
        Ok(Self {
            file,
            len: meta.len(),
        })
    }

    pub fn open(path: &std::path::Path) -> Result<Self, FaststartError> {
        let file = std::fs::File::open(path)
            .map_err(|_| FaststartError::new("IO_OPEN_FAILED", "Failed to open input file"))?;
        Self::from_file(file)
    }

    pub fn stream_range_to<W: std::io::Write>(
        &mut self,
        offset: u64,
        mut remaining: u64,
        writer: &mut W,
        mut hasher: Option<&mut Sha256>,
        scratch: &mut [u8],
    ) -> Result<(), FaststartError> {
        use std::io::{Read, Seek, SeekFrom};
        self.file
            .seek(SeekFrom::Start(offset))
            .map_err(|_| FaststartError::new("IO_SEEK_FAILED", "Failed to seek input file"))?;
        while remaining > 0 {
            let want = (remaining as usize).min(scratch.len());
            self.file
                .read_exact(&mut scratch[..want])
                .map_err(|_| FaststartError::new("IO_READ_FAILED", "Unexpected EOF reading input"))?;
            if let Some(h) = hasher.as_deref_mut() {
                h.update(&scratch[..want]);
            }
            writer
                .write_all(&scratch[..want])
                .map_err(|_| FaststartError::new("IO_WRITE_FAILED", "Failed writing output file"))?;
            remaining -= want as u64;
        }
        Ok(())
    }

    pub fn hash_range(
        &mut self,
        offset: u64,
        mut remaining: u64,
        hasher: &mut Sha256,
        scratch: &mut [u8],
    ) -> Result<(), FaststartError> {
        use std::io::{Read, Seek, SeekFrom};
        self.file
            .seek(SeekFrom::Start(offset))
            .map_err(|_| FaststartError::new("IO_SEEK_FAILED", "Failed to seek file for hashing"))?;
        while remaining > 0 {
            let want = (remaining as usize).min(scratch.len());
            self.file
                .read_exact(&mut scratch[..want])
                .map_err(|_| FaststartError::new("IO_READ_FAILED", "Unexpected EOF hashing mdat"))?;
            hasher.update(&scratch[..want]);
            remaining -= want as u64;
        }
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl BoxSource for FileSource {
    #[inline]
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> bool {
        use std::io::{Read, Seek, SeekFrom};
        if offset.checked_add(buf.len() as u64).map_or(true, |e| e > self.len) {
            return false;
        }
        if self.file.seek(SeekFrom::Start(offset)).is_err() {
            return false;
        }
        self.file.read_exact(buf).is_ok()
    }
}

pub fn tag_to_string(tag: [u8; 4]) -> String {
    let mut s = String::with_capacity(4);
    for b in tag {
        if (0x20..=0x7e).contains(&b) {
            s.push(b as char);
        } else {
            s.push('?');
        }
    }
    s
}

pub fn box_category(tag: &[u8; 4]) -> &'static str {
    match tag {
        b"ftyp" | b"styp" | b"pdin" => "header",
        b"moov" => "moov",
        b"mdat" | b"moof" => "mdat",
        b"free" | b"skip" | b"wide" => "padding",
        b"sidx" | b"mfra" => "index",
        _ => "other",
    }
}

fn is_valid_tag_bytes(tag: &[u8; 4]) -> bool {
    tag.iter().all(|&b| (0x20..=0x7e).contains(&b) || b == 0xa9)
}

fn is_valid_first_top_tag(tag: &[u8; 4]) -> bool {
    matches!(
        tag,
        b"ftyp"
            | b"styp"
            | b"moov"
            | b"mdat"
            | b"free"
            | b"skip"
            | b"wide"
            | b"pnot"
            | b"pdin"
            | b"uuid"
            | b"meta"
            | b"junk"
            | b"pict"
            | b"moof"
    )
}

/// Scans all top-level ISO-BMFF boxes in O(number of top-level boxes) without reading payloads.
pub fn scan_top_boxes<S: BoxSource>(src: &mut S) -> Result<Vec<TopBox>, FaststartError> {
    let file_len = src.len();
    if file_len < 8 {
        return Err(FaststartError::new(
            "TOO_SMALL",
            "Input is smaller than 8 bytes and cannot be an ISO-BMFF MP4/MOV file",
        ));
    }

    let mut boxes = Vec::new();
    let mut pos = 0u64;

    while pos < file_len {
        if boxes.len() >= MAX_TOP_BOXES {
            return Err(FaststartError::new(
                "TOO_MANY_BOXES",
                "Exceeded maximum top-level box count (4096)",
            ));
        }
        if file_len - pos < 8 {
            return Err(FaststartError::new(
                "TRUNCATED_BOX_HEADER",
                "Truncated trailing bytes at end of ISO-BMFF container",
            ));
        }
        let mut hdr = [0u8; 8];
        if !src.read_at(pos, &mut hdr) {
            return Err(FaststartError::new(
                "IO_READ_FAILED",
                "Failed reading top-level box header",
            ));
        }
        let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let tag = [hdr[4], hdr[5], hdr[6], hdr[7]];

        if boxes.is_empty() && !is_valid_first_top_tag(&tag) {
            return Err(FaststartError::new(
                "NOT_ISOBMFF",
                "Input does not start with a valid ISO-BMFF MP4/MOV atom",
            ));
        }
        if !is_valid_tag_bytes(&tag) {
            return Err(FaststartError::new(
                "INVALID_ATOM_TAG",
                "Encountered non-ASCII top-level atom tag; container appears corrupted",
            ));
        }

        let (size, mut header_len, largesize, to_eof) = if size32 == 1 {
            if file_len - pos < 16 {
                return Err(FaststartError::new(
                    "TRUNCATED_LARGESIZE",
                    "Truncated 64-bit largesize box header",
                ));
            }
            let mut ext = [0u8; 8];
            if !src.read_at(pos + 8, &mut ext) {
                return Err(FaststartError::new(
                    "IO_READ_FAILED",
                    "Failed reading 64-bit largesize field",
                ));
            }
            let sz64 = u64::from_be_bytes(ext);
            if sz64 < 16 {
                return Err(FaststartError::new(
                    "INVALID_LARGESIZE",
                    "64-bit largesize box is smaller than 16 bytes",
                ));
            }
            (sz64, 16u64, true, false)
        } else if size32 == 0 {
            (file_len - pos, 8u64, false, true)
        } else {
            if size32 < 8 {
                return Err(FaststartError::new(
                    "INVALID_BOX_SIZE",
                    "Encountered box with invalid size (< 8 bytes)",
                ));
            }
            (size32 as u64, 8u64, false, false)
        };

        if &tag == b"uuid" {
            if size < header_len.saturating_add(16) {
                return Err(FaststartError::new(
                    "TRUNCATED_UUID_BOX",
                    "uuid box is smaller than its 16-byte extended type header",
                ));
            }
            header_len += 16;
        }

        let end = pos.checked_add(size).ok_or_else(|| {
            FaststartError::new("BOX_SIZE_OVERFLOW", "Top-level box offset+size overflowed u64")
        })?;
        if end > file_len {
            return Err(FaststartError::new(
                "TRUNCATED_BOX",
                "Top-level box extends past end of file",
            ));
        }

        boxes.push(TopBox {
            tag,
            offset: pos,
            size,
            header_len,
            largesize,
            to_eof,
        });
        pos = end;
    }

    Ok(boxes)
}

#[derive(Clone, Debug)]
struct PatchStats {
    tracks_found: u32,
    stco_atoms_patched: u32,
    stco_entries_patched: u64,
    co64_atoms_patched: u32,
    co64_entries_patched: u64,
    sample_shifts: Vec<SampleShift>,
    has_mvex: bool,
    has_cmov: bool,
}

impl PatchStats {
    fn new() -> Self {
        Self {
            tracks_found: 0,
            stco_atoms_patched: 0,
            stco_entries_patched: 0,
            co64_atoms_patched: 0,
            co64_entries_patched: 0,
            sample_shifts: Vec::new(),
            has_mvex: false,
            has_cmov: false,
        }
    }
}

struct PatchPolicy {
    apply_delta: bool,
    delta: u64,
    insert_offset: u64,
    old_moov_start: u64,
    old_moov_end: u64,
    has_mdat_after_moov: bool,
}

fn read_child_header(buf: &[u8], offset: usize, limit: usize) -> Result<([u8; 4], usize, usize), FaststartError> {
    if limit.saturating_sub(offset) < 8 {
        return Err(FaststartError::new(
            "MALFORMED_MOOV",
            "Truncated child box header inside moov",
        ));
    }
    let size32 = u32::from_be_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ]);
    let tag = [
        buf[offset + 4],
        buf[offset + 5],
        buf[offset + 6],
        buf[offset + 7],
    ];
    let (size_u64, mut hdr_len) = if size32 == 1 {
        if limit.saturating_sub(offset) < 16 {
            return Err(FaststartError::new(
                "MALFORMED_MOOV",
                "Truncated 64-bit largesize child box header inside moov",
            ));
        }
        let sz64 = u64::from_be_bytes([
            buf[offset + 8],
            buf[offset + 9],
            buf[offset + 10],
            buf[offset + 11],
            buf[offset + 12],
            buf[offset + 13],
            buf[offset + 14],
            buf[offset + 15],
        ]);
        if sz64 < 16 {
            return Err(FaststartError::new(
                "MALFORMED_MOOV",
                "Invalid 64-bit largesize (< 16) inside moov",
            ));
        }
        (sz64, 16usize)
    } else if size32 == 0 {
        ((limit - offset) as u64, 8usize)
    } else {
        if size32 < 8 {
            return Err(FaststartError::new(
                "MALFORMED_MOOV",
                "Invalid child box size (< 8) inside moov",
            ));
        }
        (size32 as u64, 8usize)
    };

    let size = usize::try_from(size_u64).map_err(|_| {
        FaststartError::new("MALFORMED_MOOV", "Child box size exceeds addressable memory")
    })?;
    if &tag == b"uuid" {
        if size < hdr_len.saturating_add(16) {
            return Err(FaststartError::new(
                "MALFORMED_MOOV",
                "Truncated uuid child box inside moov",
            ));
        }
        hdr_len += 16;
    }
    let end = offset.checked_add(size).ok_or_else(|| {
        FaststartError::new("MALFORMED_MOOV", "Child box offset overflow inside moov")
    })?;
    if end > limit {
        return Err(FaststartError::new(
            "MALFORMED_MOOV",
            "Child box extends past parent container inside moov",
        ));
    }
    Ok((tag, size, hdr_len))
}

fn compute_shifted_offset(
    original: u64,
    policy: &PatchPolicy,
) -> Result<(u64, bool), FaststartError> {
    if !policy.apply_delta {
        return Ok((original, false));
    }
    if !policy.has_mdat_after_moov {
        let shifted = original.checked_add(policy.delta).ok_or_else(|| {
            FaststartError::new(
                "CO64_OFFSET_OVERFLOW",
                "64-bit co64 chunk offset overflowed u64 when adding moov size",
            )
        })?;
        return Ok((shifted, true));
    }
    if original >= policy.old_moov_start && original < policy.old_moov_end {
        return Err(FaststartError::new(
            "INVALID_CHUNK_OFFSET",
            "Chunk offset points inside the moov atom itself",
        ));
    }
    if original >= policy.insert_offset && original < policy.old_moov_start {
        let shifted = original.checked_add(policy.delta).ok_or_else(|| {
            FaststartError::new(
                "CO64_OFFSET_OVERFLOW",
                "64-bit co64 chunk offset overflowed u64 when adding moov size",
            )
        })?;
        Ok((shifted, true))
    } else {
        Ok((original, false))
    }
}

fn push_u64_dec(out: &mut String, mut v: u64) {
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

fn patch_stco(
    moov: &mut [u8],
    payload_start: usize,
    payload_end: usize,
    track_index: u32,
    policy: &PatchPolicy,
    stats: &mut PatchStats,
) -> Result<(), FaststartError> {
    let payload_len = payload_end.saturating_sub(payload_start);
    if payload_len < 8 {
        return Err(FaststartError::new(
            "TRUNCATED_STCO",
            "stco box is smaller than its 8-byte FullBox + entry_count header",
        ));
    }
    let entry_count = u32::from_be_bytes([
        moov[payload_start + 4],
        moov[payload_start + 5],
        moov[payload_start + 6],
        moov[payload_start + 7],
    ]) as usize;
    let needed = entry_count
        .checked_mul(4)
        .and_then(|n| n.checked_add(8))
        .ok_or_else(|| FaststartError::new("TRUNCATED_STCO", "stco entry_count overflow"))?;
    if needed > payload_len {
        return Err(FaststartError::new(
            "TRUNCATED_STCO",
            "stco entry_count exceeds stco box payload length",
        ));
    }

    if policy.apply_delta {
        stats.stco_atoms_patched = stats.stco_atoms_patched.saturating_add(1);
    }

    let entries_base = payload_start + 8;
    for i in 0..entry_count {
        let off_pos = entries_base + i * 4;
        let orig = u32::from_be_bytes([
            moov[off_pos],
            moov[off_pos + 1],
            moov[off_pos + 2],
            moov[off_pos + 3],
        ]) as u64;
        let (shifted, changed) = compute_shifted_offset(orig, policy)?;
        if shifted > u32::MAX as u64 {
            let mut msg = String::from(
                "32-bit stco chunk offset overflow (>4 GiB) on track ",
            );
            push_u64_dec(&mut msg, track_index as u64);
            msg.push_str(" entry ");
            push_u64_dec(&mut msg, i as u64);
            msg.push_str(": ");
            push_u64_dec(&mut msg, orig);
            msg.push_str(" + ");
            push_u64_dec(&mut msg, policy.delta);
            msg.push_str(" = ");
            push_u64_dec(&mut msg, shifted);
            msg.push_str(" exceeds u32::MAX; container requires stco-to-co64 64-bit promotion");
            return Err(FaststartError::new("STCO_OVERFLOW_NEEDS_CO64", msg));
        }
        if changed {
            let new_be = (shifted as u32).to_be_bytes();
            moov[off_pos..off_pos + 4].copy_from_slice(&new_be);
            stats.stco_entries_patched = stats.stco_entries_patched.saturating_add(1);
            if stats.sample_shifts.len() < MAX_SAMPLE_SHIFTS && (i < 2 || stats.sample_shifts.len() < 4) {
                stats.sample_shifts.push(SampleShift {
                    track_index,
                    atom: "stco",
                    entry_index: i as u32,
                    before: orig,
                    after: shifted,
                });
            }
        }
    }
    Ok(())
}

fn patch_co64(
    moov: &mut [u8],
    payload_start: usize,
    payload_end: usize,
    track_index: u32,
    policy: &PatchPolicy,
    stats: &mut PatchStats,
) -> Result<(), FaststartError> {
    let payload_len = payload_end.saturating_sub(payload_start);
    if payload_len < 8 {
        return Err(FaststartError::new(
            "TRUNCATED_CO64",
            "co64 box is smaller than its 8-byte FullBox + entry_count header",
        ));
    }
    let entry_count = u32::from_be_bytes([
        moov[payload_start + 4],
        moov[payload_start + 5],
        moov[payload_start + 6],
        moov[payload_start + 7],
    ]) as usize;
    let needed = entry_count
        .checked_mul(8)
        .and_then(|n| n.checked_add(8))
        .ok_or_else(|| FaststartError::new("TRUNCATED_CO64", "co64 entry_count overflow"))?;
    if needed > payload_len {
        return Err(FaststartError::new(
            "TRUNCATED_CO64",
            "co64 entry_count exceeds co64 box payload length",
        ));
    }

    if policy.apply_delta {
        stats.co64_atoms_patched = stats.co64_atoms_patched.saturating_add(1);
    }

    let entries_base = payload_start + 8;
    for i in 0..entry_count {
        let off_pos = entries_base + i * 8;
        let orig = u64::from_be_bytes([
            moov[off_pos],
            moov[off_pos + 1],
            moov[off_pos + 2],
            moov[off_pos + 3],
            moov[off_pos + 4],
            moov[off_pos + 5],
            moov[off_pos + 6],
            moov[off_pos + 7],
        ]);
        let (shifted, changed) = compute_shifted_offset(orig, policy)?;
        if changed {
            let new_be = shifted.to_be_bytes();
            moov[off_pos..off_pos + 8].copy_from_slice(&new_be);
            stats.co64_entries_patched = stats.co64_entries_patched.saturating_add(1);
            if stats.sample_shifts.len() < MAX_SAMPLE_SHIFTS && (i < 2 || stats.sample_shifts.len() < 4) {
                stats.sample_shifts.push(SampleShift {
                    track_index,
                    atom: "co64",
                    entry_index: i as u32,
                    before: orig,
                    after: shifted,
                });
            }
        }
    }
    Ok(())
}

/// Inspects `moov` direct children for `mvex`/`cmov` and walks `trak -> mdia -> minf -> stbl -> (stco|co64)`.
fn scan_and_patch_moov(
    moov: &mut [u8],
    moov_hdr_len: usize,
    policy: &PatchPolicy,
) -> Result<PatchStats, FaststartError> {
    let mut stats = PatchStats::new();
    let moov_limit = moov.len();

    // Pass 1 over direct children of `moov`: detect `mvex` (fragmented) and `cmov` (compressed) before patching.
    let mut pos = moov_hdr_len;
    let mut trak_ranges: Vec<(usize, usize)> = Vec::new();
    while pos < moov_limit {
        let (tag, sz, hdr) = read_child_header(moov, pos, moov_limit)?;
        if &tag == b"mvex" {
            stats.has_mvex = true;
        } else if &tag == b"cmov" {
            stats.has_cmov = true;
        } else if &tag == b"trak" {
            trak_ranges.push((pos + hdr, pos + sz));
        }
        pos += sz;
    }

    stats.tracks_found = trak_ranges.len() as u32;

    if stats.has_mvex {
        // Fragmented MP4: safe no-op, do not mutate moov.
        return Ok(stats);
    }
    if stats.has_cmov && policy.apply_delta {
        return Err(FaststartError::new(
            "COMPRESSED_MOOV",
            "Compressed QuickTime cmov atom inside moov cannot be patched without decompression",
        ));
    }

    // Pass 2: traverse trak -> mdia -> minf -> stbl -> (stco | co64)
    for (ti, (trak_start, trak_end)) in trak_ranges.into_iter().enumerate() {
        let track_index = (ti + 1) as u32;
        let mut p_trak = trak_start;
        while p_trak < trak_end {
            let (t_tag, t_sz, t_hdr) = read_child_header(moov, p_trak, trak_end)?;
            if &t_tag == b"mdia" {
                let mut p_mdia = p_trak + t_hdr;
                let mdia_end = p_trak + t_sz;
                while p_mdia < mdia_end {
                    let (m_tag, m_sz, m_hdr) = read_child_header(moov, p_mdia, mdia_end)?;
                    if &m_tag == b"minf" {
                        let mut p_minf = p_mdia + m_hdr;
                        let minf_end = p_mdia + m_sz;
                        while p_minf < minf_end {
                            let (i_tag, i_sz, i_hdr) = read_child_header(moov, p_minf, minf_end)?;
                            if &i_tag == b"stbl" {
                                let mut p_stbl = p_minf + i_hdr;
                                let stbl_end = p_minf + i_sz;
                                while p_stbl < stbl_end {
                                    let (s_tag, s_sz, s_hdr) =
                                        read_child_header(moov, p_stbl, stbl_end)?;
                                    if &s_tag == b"stco" {
                                        patch_stco(
                                            moov,
                                            p_stbl + s_hdr,
                                            p_stbl + s_sz,
                                            track_index,
                                            policy,
                                            &mut stats,
                                        )?;
                                    } else if &s_tag == b"co64" {
                                        patch_co64(
                                            moov,
                                            p_stbl + s_hdr,
                                            p_stbl + s_sz,
                                            track_index,
                                            policy,
                                            &mut stats,
                                        )?;
                                    }
                                    p_stbl += s_sz;
                                }
                            }
                            p_minf += i_sz;
                        }
                    }
                    p_mdia += m_sz;
                }
            }
            p_trak += t_sz;
        }
    }

    Ok(stats)
}

struct RelocationPlan {
    status: RelocateStatus,
    atoms_before: Vec<TopBox>,
    atoms_after: Vec<TopBox>,
    insert_idx: usize,
    moov_idx: usize,
    patched_moov: Vec<u8>,
    report: RelocateReport,
}

fn build_plan<S: BoxSource>(src: &mut S) -> Result<RelocationPlan, FaststartError> {
    let input_bytes = src.len();
    let atoms_before = scan_top_boxes(src)?;

    let mut moov_indices = Vec::new();
    let mut first_mdat_idx: Option<usize> = None;
    let mut mdat_box_bytes = 0u64;
    let mut mdat_payload_bytes = 0u64;
    let mut mdat_count = 0u32;
    let mut top_fragmented = false;

    for (i, b) in atoms_before.iter().enumerate() {
        if &b.tag == b"moov" {
            moov_indices.push(i);
        } else if &b.tag == b"mdat" {
            if first_mdat_idx.is_none() {
                first_mdat_idx = Some(i);
            }
            mdat_box_bytes = mdat_box_bytes.saturating_add(b.size);
            mdat_payload_bytes = mdat_payload_bytes.saturating_add(b.payload_len());
            mdat_count = mdat_count.saturating_add(1);
        } else if matches!(&b.tag, b"moof" | b"sidx" | b"mfra") {
            top_fragmented = true;
        }
    }

    if moov_indices.is_empty() {
        return Err(FaststartError::new(
            "NO_MOOV",
            "Container has no top-level moov atom",
        ));
    }
    if moov_indices.len() > 1 {
        return Err(FaststartError::new(
            "MULTIPLE_MOOV",
            "Container has multiple top-level moov atoms; refusing ambiguous relocation",
        ));
    }

    let moov_idx = moov_indices[0];
    let moov_box = atoms_before[moov_idx].clone();
    if moov_box.size > MAX_MOOV_BYTES {
        return Err(FaststartError::new(
            "MOOV_TOO_LARGE",
            "moov atom exceeds 256 MiB safety cap",
        ));
    }

    // Read moov atom into memory for inspection and atomic pre-write patching.
    let mut moov_buf = vec![0u8; moov_box.size as usize];
    if !src.read_at(moov_box.offset, &mut moov_buf) {
        return Err(FaststartError::new(
            "IO_READ_FAILED",
            "Failed reading moov atom bytes",
        ));
    }

    // Find insertion index immediately after `ftyp` (or `styp`) before `first_mdat_idx`.
    let insert_idx = {
        let bound = first_mdat_idx.unwrap_or(moov_idx).min(moov_idx);
        let mut idx = 0usize;
        for (i, b) in atoms_before[..bound].iter().enumerate() {
            if &b.tag == b"ftyp" || &b.tag == b"styp" {
                idx = i + 1;
            }
        }
        idx
    };
    let insert_offset = if insert_idx == 0 {
        0
    } else {
        let prev = &atoms_before[insert_idx - 1];
        prev.offset.saturating_add(prev.size)
    };

    let has_mdat_after_moov = atoms_before[moov_idx + 1..]
        .iter()
        .any(|b| &b.tag == b"mdat");

    let needs_relocation_layout = match first_mdat_idx {
        Some(mi) => moov_idx > mi,
        None => false,
    };

    let policy = PatchPolicy {
        apply_delta: needs_relocation_layout && !top_fragmented,
        delta: moov_box.size,
        insert_offset,
        old_moov_start: moov_box.offset,
        old_moov_end: moov_box.offset.saturating_add(moov_box.size),
        has_mdat_after_moov,
    };

    let stats = scan_and_patch_moov(&mut moov_buf, moov_box.header_len as usize, &policy)?;
    let fragmented = top_fragmented || stats.has_mvex;

    let (status, note) = if fragmented {
        (
            RelocateStatus::FragmentedNoOp,
            String::from("Fragmented MP4 (moof/mvex/sidx) detected; preserved unmodified as a safe no-op"),
        )
    } else if first_mdat_idx.is_none() {
        (
            RelocateStatus::NoMdatNoOp,
            String::from("No mdat payload box present; container preserved unmodified"),
        )
    } else if !needs_relocation_layout {
        (
            RelocateStatus::AlreadyFaststart,
            String::from("moov already precedes mdat; container is already faststart (idempotent no-op)"),
        )
    } else {
        (
            RelocateStatus::Relocated,
            String::from("Relocated moov immediately after ftyp and patched every stco/co64 chunk offset"),
        )
    };

    let (atoms_after, moov_new_offset, mdat_old_offset, mdat_new_offset, offset_delta, seek_saved) =
        if status == RelocateStatus::Relocated {
            // If moov originally used size32 == 0 (to-EOF), materialize its explicit 32-bit size before moving it ahead of mdat.
            if moov_box.to_eof {
                let sz32 = u32::try_from(moov_box.size).map_err(|_| {
                    FaststartError::new(
                        "MOOV_TOO_LARGE",
                        "to-EOF moov atom exceeds 4 GiB header limit",
                    )
                })?;
                moov_buf[0..4].copy_from_slice(&sz32.to_be_bytes());
            }

            let mut after = Vec::with_capacity(atoms_before.len());
            for b in &atoms_before[..insert_idx] {
                after.push(b.clone());
            }
            let mut moved_moov = moov_box.clone();
            moved_moov.offset = insert_offset;
            moved_moov.to_eof = false;
            after.push(moved_moov);
            for b in &atoms_before[insert_idx..moov_idx] {
                let mut shifted = b.clone();
                shifted.offset = shifted.offset.saturating_add(moov_box.size);
                after.push(shifted);
            }
            for b in &atoms_before[moov_idx + 1..] {
                after.push(b.clone());
            }

            let mdat_old = atoms_before[first_mdat_idx.unwrap()].offset;
            let mdat_new = mdat_old.saturating_add(moov_box.size);
            let seek_saved = moov_box.offset.saturating_sub(insert_offset);
            (
                after,
                insert_offset,
                mdat_old,
                mdat_new,
                moov_box.size,
                seek_saved,
            )
        } else {
            let mdat_off = first_mdat_idx.map(|i| atoms_before[i].offset).unwrap_or(0);
            (
                atoms_before.clone(),
                moov_box.offset,
                mdat_off,
                mdat_off,
                0,
                0,
            )
        };

    let faststart_before = match first_mdat_idx {
        Some(mi) => moov_idx < mi,
        None => true,
    };
    let faststart_after = status.is_faststart_after();

    let report = RelocateReport {
        status,
        faststart_before,
        faststart_after,
        fragmented,
        input_bytes,
        output_bytes: input_bytes,
        moov_old_offset: moov_box.offset,
        moov_new_offset,
        moov_bytes: moov_box.size,
        mdat_old_offset,
        mdat_new_offset,
        mdat_box_bytes,
        mdat_payload_bytes,
        mdat_count,
        offset_delta,
        seek_overhead_saved_bytes: seek_saved,
        tracks_found: stats.tracks_found,
        stco_atoms_patched: if status == RelocateStatus::Relocated {
            stats.stco_atoms_patched
        } else {
            0
        },
        stco_entries_patched: if status == RelocateStatus::Relocated {
            stats.stco_entries_patched
        } else {
            0
        },
        co64_atoms_patched: if status == RelocateStatus::Relocated {
            stats.co64_atoms_patched
        } else {
            0
        },
        co64_entries_patched: if status == RelocateStatus::Relocated {
            stats.co64_entries_patched
        } else {
            0
        },
        sample_shifts: if status == RelocateStatus::Relocated {
            stats.sample_shifts
        } else {
            Vec::new()
        },
        atoms_before: atoms_before.clone(),
        atoms_after: atoms_after.clone(),
        mdat_sha256_before: String::new(),
        mdat_sha256_after: String::new(),
        mdat_verified: false,
        note,
    };

    Ok(RelocationPlan {
        status,
        atoms_before,
        atoms_after,
        insert_idx,
        moov_idx,
        patched_moov: moov_buf,
        report,
    })
}

fn hash_mdat_in_slice(data: &[u8], boxes: &[TopBox]) -> String {
    let mut h = Sha256::new();
    for b in boxes {
        if &b.tag == b"mdat" {
            let start = b.payload_offset() as usize;
            let end = (b.offset + b.size) as usize;
            h.update(&data[start..end]);
        }
    }
    h.finalize_hex()
}

/// Checks an in-memory MP4/MOV buffer without allocating a relocated output buffer.
/// Simulates full `moov` validation and `stco`/`co64` overflow checks.
pub fn check_bytes(input: &[u8]) -> Result<RelocateReport, FaststartError> {
    let mut src = SliceSource(input);
    let plan = build_plan(&mut src)?;
    Ok(plan.report)
}

/// Relocates `moov` before `mdat` in memory, returning exact output bytes + verified SHA-256 report.
pub fn relocate_bytes(input: &[u8]) -> Result<(Vec<u8>, RelocateReport), FaststartError> {
    let mut src = SliceSource(input);
    let mut plan = build_plan(&mut src)?;

    let before_hash = hash_mdat_in_slice(input, &plan.atoms_before);

    let output = if plan.status == RelocateStatus::Relocated {
        let mut out = Vec::with_capacity(input.len());
        for b in &plan.atoms_before[..plan.insert_idx] {
            let s = b.offset as usize;
            let e = (b.offset + b.size) as usize;
            out.extend_from_slice(&input[s..e]);
        }
        out.extend_from_slice(&plan.patched_moov);
        for b in &plan.atoms_before[plan.insert_idx..plan.moov_idx] {
            let s = b.offset as usize;
            let e = (b.offset + b.size) as usize;
            out.extend_from_slice(&input[s..e]);
        }
        for b in &plan.atoms_before[plan.moov_idx + 1..] {
            let s = b.offset as usize;
            let e = (b.offset + b.size) as usize;
            out.extend_from_slice(&input[s..e]);
        }
        out
    } else {
        input.to_vec()
    };

    let after_hash = hash_mdat_in_slice(&output, &plan.atoms_after);
    if before_hash != after_hash {
        return Err(FaststartError::new(
            "MDAT_CHECKSUM_MISMATCH",
            "Internal verification error: mdat SHA-256 changed during relocation",
        ));
    }

    plan.report.output_bytes = output.len() as u64;
    plan.report.mdat_sha256_before = before_hash;
    plan.report.mdat_sha256_after = after_hash;
    plan.report.mdat_verified = true;
    Ok((output, plan.report))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn check_file(path: &std::path::Path, hash_mdat: bool) -> Result<RelocateReport, FaststartError> {
    let mut src = FileSource::open(path)?;
    let mut plan = build_plan(&mut src)?;
    if hash_mdat {
        let mut scratch = vec![0u8; 256 * 1024];
        let mut h = Sha256::new();
        for b in &plan.atoms_before {
            if &b.tag == b"mdat" {
                src.hash_range(b.payload_offset(), b.payload_len(), &mut h, &mut scratch)?;
            }
        }
        plan.report.mdat_sha256_before = h.finalize_hex();
    }
    Ok(plan.report)
}

#[cfg(not(target_arch = "wasm32"))]
fn relocate_plan_to_file(
    src: &mut FileSource,
    mut plan: RelocationPlan,
    mut out_file: std::fs::File,
) -> Result<RelocateReport, FaststartError> {
    use std::io::{BufWriter, Seek, SeekFrom, Write};

    out_file
        .set_len(0)
        .map_err(|_| FaststartError::new("IO_WRITE_FAILED", "Failed resetting output file"))?;
    out_file
        .seek(SeekFrom::Start(0))
        .map_err(|_| FaststartError::new("IO_SEEK_FAILED", "Failed seeking output file"))?;

    let mut writer = BufWriter::with_capacity(256 * 1024, out_file);
    let mut scratch = vec![0u8; 256 * 1024];
    let mut before_hasher = Sha256::new();

    fn write_box_streaming<W: std::io::Write>(
        src: &mut FileSource,
        b: &TopBox,
        writer: &mut W,
        before_hasher: &mut Sha256,
        scratch: &mut [u8],
    ) -> Result<(), FaststartError> {
        if &b.tag == b"mdat" {
            // Stream box header without hashing, then stream mdat payload bytes into SHA-256.
            src.stream_range_to(b.offset, b.header_len, writer, None, scratch)?;
            src.stream_range_to(
                b.payload_offset(),
                b.payload_len(),
                writer,
                Some(before_hasher),
                scratch,
            )?;
        } else {
            src.stream_range_to(b.offset, b.size, writer, None, scratch)?;
        }
        Ok(())
    }

    if plan.status == RelocateStatus::Relocated {
        for b in &plan.atoms_before[..plan.insert_idx] {
            write_box_streaming(src, b, &mut writer, &mut before_hasher, &mut scratch)?;
        }
        writer
            .write_all(&plan.patched_moov)
            .map_err(|_| FaststartError::new("IO_WRITE_FAILED", "Failed writing patched moov"))?;
        for b in &plan.atoms_before[plan.insert_idx..plan.moov_idx] {
            write_box_streaming(src, b, &mut writer, &mut before_hasher, &mut scratch)?;
        }
        for b in &plan.atoms_before[plan.moov_idx + 1..] {
            write_box_streaming(src, b, &mut writer, &mut before_hasher, &mut scratch)?;
        }
    } else {
        for b in &plan.atoms_before {
            write_box_streaming(src, b, &mut writer, &mut before_hasher, &mut scratch)?;
        }
    }

    let out_file = writer
        .into_inner()
        .map_err(|_| FaststartError::new("IO_FLUSH_FAILED", "Failed flushing output file"))?;

    let before_hex = before_hasher.finalize_hex();

    // Independent read-back verification directly on the open output file handle (zero TOCTOU).
    let mut verify_src = FileSource::from_file(out_file)?;
    let out_boxes = scan_top_boxes(&mut verify_src)?;
    let mut after_hasher = Sha256::new();
    for b in &out_boxes {
        if &b.tag == b"mdat" {
            verify_src.hash_range(b.payload_offset(), b.payload_len(), &mut after_hasher, &mut scratch)?;
        }
    }
    let after_hex = after_hasher.finalize_hex();
    if before_hex != after_hex {
        return Err(FaststartError::new(
            "MDAT_CHECKSUM_MISMATCH",
            "Post-write readback failed: output mdat SHA-256 differed from input",
        ));
    }

    plan.report.output_bytes = verify_src.len();
    plan.report.mdat_sha256_before = before_hex;
    plan.report.mdat_sha256_after = after_hex;
    plan.report.mdat_verified = true;
    Ok(plan.report)
}

/// Streams a relocated MP4 directly into an already-opened read+write `File` handle
/// (such as an exclusively created `create_new(true)` temp file) and verifies `mdat` SHA-256.
#[cfg(not(target_arch = "wasm32"))]
pub fn relocate_to_file(
    in_path: &std::path::Path,
    out_file: std::fs::File,
) -> Result<RelocateReport, FaststartError> {
    let mut src = FileSource::open(in_path)?;
    let plan = build_plan(&mut src)?;
    relocate_plan_to_file(&mut src, plan, out_file)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn relocate_file(
    in_path: &std::path::Path,
    out_path: &std::path::Path,
) -> Result<RelocateReport, FaststartError> {
    let mut src = FileSource::open(in_path)?;
    let plan = build_plan(&mut src)?;

    let out_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(out_path)
        .map_err(|_| FaststartError::new("IO_CREATE_FAILED", "Failed creating output file"))?;

    let res = relocate_plan_to_file(&mut src, plan, out_file);
    if res.is_err() {
        let _ = std::fs::remove_file(out_path);
    }
    res
}

/// Relocates `in_path` into a newly created `out_path` using `create_new(true)` (`O_EXCL`),
/// failing with `OUTPUT_EXISTS` rather than clobbering an existing file or following a symlink.
#[cfg(not(target_arch = "wasm32"))]
pub fn relocate_file_exclusive(
    in_path: &std::path::Path,
    out_path: &std::path::Path,
) -> Result<RelocateReport, FaststartError> {
    let mut src = FileSource::open(in_path)?;
    let plan = build_plan(&mut src)?;

    let out_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(out_path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                FaststartError::new(
                    "OUTPUT_EXISTS",
                    "Output file already exists (pass --force to overwrite)",
                )
            } else {
                FaststartError::new("IO_CREATE_FAILED", "Failed creating output file")
            }
        })?;

    let res = relocate_plan_to_file(&mut src, plan, out_file);
    if res.is_err() {
        let _ = std::fs::remove_file(out_path);
    }
    res
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub struct VerifyReport {
    pub mdat_verified: bool,
    pub original_bytes: u64,
    pub fixed_bytes: u64,
    pub original_faststart: bool,
    pub fixed_faststart: bool,
    pub mdat_payload_bytes_before: u64,
    pub mdat_payload_bytes_after: u64,
    pub mdat_sha256_before: String,
    pub mdat_sha256_after: String,
}

#[cfg(not(target_arch = "wasm32"))]
pub fn verify_files(
    original_path: &std::path::Path,
    fixed_path: &std::path::Path,
) -> Result<VerifyReport, FaststartError> {
    let mut orig_src = FileSource::open(original_path)?;
    let mut fixed_src = FileSource::open(fixed_path)?;
    let orig_boxes = scan_top_boxes(&mut orig_src)?;
    let fixed_boxes = scan_top_boxes(&mut fixed_src)?;

    let mut scratch = vec![0u8; 256 * 1024];
    let mut h1 = Sha256::new();
    let mut mdat_bytes_1 = 0u64;
    for b in &orig_boxes {
        if &b.tag == b"mdat" {
            orig_src.hash_range(b.payload_offset(), b.payload_len(), &mut h1, &mut scratch)?;
            mdat_bytes_1 = mdat_bytes_1.saturating_add(b.payload_len());
        }
    }
    let mut h2 = Sha256::new();
    let mut mdat_bytes_2 = 0u64;
    for b in &fixed_boxes {
        if &b.tag == b"mdat" {
            fixed_src.hash_range(b.payload_offset(), b.payload_len(), &mut h2, &mut scratch)?;
            mdat_bytes_2 = mdat_bytes_2.saturating_add(b.payload_len());
        }
    }

    let sha1 = h1.finalize_hex();
    let sha2 = h2.finalize_hex();

    let is_fast = |boxes: &[TopBox]| -> bool {
        let moov = boxes.iter().position(|b| &b.tag == b"moov");
        let mdat = boxes.iter().position(|b| &b.tag == b"mdat");
        match (moov, mdat) {
            (Some(mo), Some(md)) => mo < md,
            (Some(_), None) => true,
            _ => false,
        }
    };

    Ok(VerifyReport {
        mdat_verified: sha1 == sha2 && mdat_bytes_1 == mdat_bytes_2,
        original_bytes: orig_src.len(),
        fixed_bytes: fixed_src.len(),
        original_faststart: is_fast(&orig_boxes),
        fixed_faststart: is_fast(&fixed_boxes),
        mdat_payload_bytes_before: mdat_bytes_1,
        mdat_payload_bytes_after: mdat_bytes_2,
        mdat_sha256_before: sha1,
        mdat_sha256_after: sha2,
    })
}
