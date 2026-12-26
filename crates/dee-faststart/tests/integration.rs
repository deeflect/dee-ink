#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use dee_faststart::{
    check_bytes, relocate_bytes, relocate_file, report_to_json, scan_top_boxes, sha256_hex,
    verify_files, RelocateStatus, SliceSource,
};

// ---------- Synthetic ISO-BMFF Box Builders ----------

fn box4(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(payload);
    out
}

fn box64(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = (16 + payload.len()) as u64;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn full_box(tag: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(4 + body.len());
    p.push(version);
    p.push(((flags >> 16) & 0xff) as u8);
    p.push(((flags >> 8) & 0xff) as u8);
    p.push((flags & 0xff) as u8);
    p.extend_from_slice(body);
    box4(tag, &p)
}

fn build_ftyp() -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(b"isom");
    p.extend_from_slice(&512u32.to_be_bytes());
    p.extend_from_slice(b"isom");
    p.extend_from_slice(b"iso2");
    p.extend_from_slice(b"avc1");
    p.extend_from_slice(b"mp41");
    box4(b"ftyp", &p)
}

fn build_mvhd() -> Vec<u8> {
    let mut b = vec![0u8; 96];
    b[8..12].copy_from_slice(&1000u32.to_be_bytes());
    b[12..16].copy_from_slice(&5000u32.to_be_bytes());
    full_box(b"mvhd", 0, 0, &b)
}

fn build_stco(offsets: &[u32]) -> Vec<u8> {
    let mut b = Vec::with_capacity(4 + offsets.len() * 4);
    b.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
    for &o in offsets {
        b.extend_from_slice(&o.to_be_bytes());
    }
    full_box(b"stco", 0, 0, &b)
}

fn build_co64(offsets: &[u64]) -> Vec<u8> {
    let mut b = Vec::with_capacity(4 + offsets.len() * 8);
    b.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
    for &o in offsets {
        b.extend_from_slice(&o.to_be_bytes());
    }
    full_box(b"co64", 0, 0, &b)
}

fn build_trak_with_stbl(stbl_children: &[u8]) -> Vec<u8> {
    let stbl = box4(b"stbl", stbl_children);
    let minf = box4(b"minf", &stbl);
    let mdia = box4(b"mdia", &minf);
    box4(b"trak", &mdia)
}

fn read_first_stco_entries(mp4: &[u8]) -> Vec<u32> {
    let mut src = SliceSource(mp4);
    let boxes = scan_top_boxes(&mut src).expect("scan");
    let moov = boxes.iter().find(|b| &b.tag == b"moov").expect("moov");
    let mb = &mp4[moov.offset as usize..(moov.offset + moov.size) as usize];
    // Locate exact b"stco" marker inside synthetic moov
    let pos = mb
        .windows(4)
        .position(|w| w == b"stco")
        .expect("stco tag");
    let count = u32::from_be_bytes([mb[pos + 8], mb[pos + 9], mb[pos + 10], mb[pos + 11]]) as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let p = pos + 12 + i * 4;
        out.push(u32::from_be_bytes([mb[p], mb[p + 1], mb[p + 2], mb[p + 3]]));
    }
    out
}

fn read_first_co64_entries(mp4: &[u8]) -> Vec<u64> {
    let mut src = SliceSource(mp4);
    let boxes = scan_top_boxes(&mut src).expect("scan");
    let moov = boxes.iter().find(|b| &b.tag == b"moov").expect("moov");
    let mb = &mp4[moov.offset as usize..(moov.offset + moov.size) as usize];
    let pos = mb
        .windows(4)
        .position(|w| w == b"co64")
        .expect("co64 tag");
    let count = u32::from_be_bytes([mb[pos + 8], mb[pos + 9], mb[pos + 10], mb[pos + 11]]) as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let p = pos + 12 + i * 8;
        out.push(u64::from_be_bytes([
            mb[p],
            mb[p + 1],
            mb[p + 2],
            mb[p + 3],
            mb[p + 4],
            mb[p + 5],
            mb[p + 6],
            mb[p + 7],
        ]));
    }
    out
}

fn make_pseudo_random_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.push((x & 0xff) as u8);
    }
    out
}

fn build_standard_tail_mp4(mdat_len: usize) -> Vec<u8> {
    let ftyp = build_ftyp();
    let payload = make_pseudo_random_bytes(mdat_len, 0xdead_beef_cafe_1234);
    let mdat = box4(b"mdat", &payload);
    let mdat_payload_start = (ftyp.len() + 8) as u32;
    let stco = build_stco(&[
        mdat_payload_start,
        mdat_payload_start + 64,
        mdat_payload_start + 256,
    ]);
    let trak = build_trak_with_stbl(&stco);
    let mut moov_body = build_mvhd();
    moov_body.extend_from_slice(&trak);
    let moov = box4(b"moov", &moov_body);

    let mut out = Vec::new();
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&mdat);
    out.extend_from_slice(&moov);
    out
}

fn temp_test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "dee-faststart-test-{}-{}",
        name,
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp test dir");
    dir
}

// ---------- Tests ----------

#[test]
fn t01_sha256_nist_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    let many_a = vec![b'a'; 1000];
    assert_eq!(
        sha256_hex(&many_a),
        "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
    );
}

#[test]
fn t02_tail_moov_relocation_basic() {
    let mp4 = build_standard_tail_mp4(4096);
    let before_offsets = read_first_stco_entries(&mp4);

    let (fixed, rep) = relocate_bytes(&mp4).expect("relocate");
    assert_eq!(rep.status, RelocateStatus::Relocated);
    assert!(!rep.faststart_before);
    assert!(rep.faststart_after);
    assert_eq!(fixed.len(), mp4.len());
    assert_eq!(rep.moov_new_offset, 32); // right after 32-byte ftyp
    assert_eq!(rep.offset_delta, rep.moov_bytes);
    assert_eq!(rep.stco_atoms_patched, 1);
    assert_eq!(rep.stco_entries_patched, 3);
    assert!(rep.mdat_verified);
    assert_eq!(rep.mdat_sha256_before, rep.mdat_sha256_after);

    let after_offsets = read_first_stco_entries(&fixed);
    for (b, a) in before_offsets.iter().zip(after_offsets.iter()) {
        assert_eq!(*a as u64, *b as u64 + rep.moov_bytes);
    }

    // Verify top-level box sequence is ftyp | moov | mdat
    let tags: Vec<String> = rep.atoms_after.iter().map(|b| b.tag_str()).collect();
    assert_eq!(tags, vec!["ftyp", "moov", "mdat"]);
}

#[test]
fn t03_already_faststart_is_idempotent_noop() {
    let tail = build_standard_tail_mp4(2048);
    let (once, rep1) = relocate_bytes(&tail).expect("first pass");
    assert_eq!(rep1.status, RelocateStatus::Relocated);

    let (twice, rep2) = relocate_bytes(&once).expect("second pass");
    assert_eq!(rep2.status, RelocateStatus::AlreadyFaststart);
    assert!(rep2.faststart_before);
    assert!(rep2.faststart_after);
    assert_eq!(rep2.offset_delta, 0);
    assert_eq!(rep2.stco_entries_patched, 0);
    assert_eq!(once, twice);
    assert!(rep2.mdat_verified);
    assert_eq!(rep1.mdat_sha256_after, rep2.mdat_sha256_after);
}

#[test]
fn t04_multi_track_stco_and_co64_offset_patching() {
    let ftyp = build_ftyp();
    let payload = make_pseudo_random_bytes(8192, 99);
    let mdat = box4(b"mdat", &payload);
    let base = (ftyp.len() + 8) as u64;

    let t1 = build_trak_with_stbl(&build_stco(&[base as u32, (base + 128) as u32, (base + 512) as u32]));
    let t2 = build_trak_with_stbl(&build_co64(&[base + 1024, base + 4096]));
    let t3 = build_trak_with_stbl(&build_stco(&[])); // empty subtitle/meta track

    let mut moov_body = build_mvhd();
    moov_body.extend_from_slice(&t1);
    moov_body.extend_from_slice(&t2);
    moov_body.extend_from_slice(&t3);
    let moov = box4(b"moov", &moov_body);

    let mut mp4 = Vec::new();
    mp4.extend_from_slice(&ftyp);
    mp4.extend_from_slice(&mdat);
    mp4.extend_from_slice(&moov);

    let (fixed, rep) = relocate_bytes(&mp4).expect("relocate multi-track");
    assert_eq!(rep.status, RelocateStatus::Relocated);
    assert_eq!(rep.tracks_found, 3);
    assert_eq!(rep.stco_atoms_patched, 2);
    assert_eq!(rep.stco_entries_patched, 3);
    assert_eq!(rep.co64_atoms_patched, 1);
    assert_eq!(rep.co64_entries_patched, 2);
    assert!(rep.mdat_verified);

    let delta = moov.len() as u64;
    let stco_after = read_first_stco_entries(&fixed);
    assert_eq!(
        stco_after,
        vec![
            (base + delta) as u32,
            (base + 128 + delta) as u32,
            (base + 512 + delta) as u32
        ]
    );
    let co64_after = read_first_co64_entries(&fixed);
    assert_eq!(co64_after, vec![base + 1024 + delta, base + 4096 + delta]);
}

#[test]
fn t05_free_wide_skip_atoms_preserved_and_shifted() {
    let ftyp = build_ftyp();
    let free1 = box4(b"free", &[0u8; 24]);
    let wide = box4(b"wide", &[]);
    let payload = make_pseudo_random_bytes(1024, 7);
    let mdat = box4(b"mdat", &payload);
    let skip = box4(b"skip", &[0x11; 12]);
    let free2 = box4(b"free", &[0x22; 16]);

    let mdat_payload_off = (ftyp.len() + free1.len() + wide.len() + 8) as u32;
    let mut moov_body = build_mvhd();
    moov_body.extend_from_slice(&build_trak_with_stbl(&build_stco(&[
        mdat_payload_off,
        mdat_payload_off + 500,
    ])));
    let moov = box4(b"moov", &moov_body);

    let mut mp4 = Vec::new();
    mp4.extend_from_slice(&ftyp);
    mp4.extend_from_slice(&free1);
    mp4.extend_from_slice(&wide);
    mp4.extend_from_slice(&mdat);
    mp4.extend_from_slice(&skip);
    mp4.extend_from_slice(&moov);
    mp4.extend_from_slice(&free2);

    let (fixed, rep) = relocate_bytes(&mp4).expect("relocate with padding");
    assert_eq!(fixed.len(), mp4.len());
    let tags: Vec<String> = rep.atoms_after.iter().map(|b| b.tag_str()).collect();
    assert_eq!(
        tags,
        vec!["ftyp", "moov", "free", "wide", "mdat", "skip", "free"]
    );
    assert_eq!(
        read_first_stco_entries(&fixed),
        vec![
            mdat_payload_off + moov.len() as u32,
            mdat_payload_off + 500 + moov.len() as u32
        ]
    );
    assert!(rep.mdat_verified);
}

#[test]
fn t06_largesize_64bit_boxes_top_and_nested() {
    let ftyp = build_ftyp();
    let payload = make_pseudo_random_bytes(2048, 42);
    let mdat = box64(b"mdat", &payload);
    let base = (ftyp.len() + 16) as u64;

    let co64 = build_co64(&[base, base + 777]);
    let stbl = box64(b"stbl", &co64);
    let minf = box64(b"minf", &stbl);
    let mdia = box64(b"mdia", &minf);
    let trak = box64(b"trak", &mdia);
    let mut moov_body = build_mvhd();
    moov_body.extend_from_slice(&trak);
    let moov = box64(b"moov", &moov_body);

    let mut mp4 = Vec::new();
    mp4.extend_from_slice(&ftyp);
    mp4.extend_from_slice(&mdat);
    mp4.extend_from_slice(&moov);

    let (fixed, rep) = relocate_bytes(&mp4).expect("relocate largesize");
    assert_eq!(rep.status, RelocateStatus::Relocated);
    assert_eq!(fixed.len(), mp4.len());
    assert!(rep.atoms_after[1].largesize);
    assert!(rep.atoms_after[2].largesize);
    let delta = moov.len() as u64;
    assert_eq!(
        read_first_co64_entries(&fixed),
        vec![base + delta, base + 777 + delta]
    );
    assert!(rep.mdat_verified);
}

#[test]
fn t07_moov_size_zero_to_eof_rewritten_explicit() {
    let ftyp = build_ftyp();
    let payload = make_pseudo_random_bytes(1024, 123);
    let mdat = box4(b"mdat", &payload);
    let base = (ftyp.len() + 8) as u32;
    let mut moov_body = build_mvhd();
    moov_body.extend_from_slice(&build_trak_with_stbl(&build_stco(&[base])));
    let mut moov = box4(b"moov", &moov_body);
    let real_moov_len = moov.len() as u32;
    // Mark moov size32 = 0 (extends to EOF)
    moov[0..4].copy_from_slice(&0u32.to_be_bytes());

    let mut mp4 = Vec::new();
    mp4.extend_from_slice(&ftyp);
    mp4.extend_from_slice(&mdat);
    mp4.extend_from_slice(&moov);

    let (fixed, rep) = relocate_bytes(&mp4).expect("relocate size0 moov");
    assert_eq!(rep.status, RelocateStatus::Relocated);
    assert_eq!(fixed.len(), mp4.len());
    // Re-scan fixed output to prove moov no longer swallows mdat!
    let mut src = SliceSource(&fixed);
    let boxes = scan_top_boxes(&mut src).expect("rescan fixed");
    assert_eq!(boxes.len(), 3);
    assert_eq!(&boxes[1].tag, b"moov");
    assert_eq!(boxes[1].size, real_moov_len as u64);
    assert!(!boxes[1].to_eof);
    assert_eq!(&boxes[2].tag, b"mdat");
    assert_eq!(read_first_stco_entries(&fixed), vec![base + real_moov_len]);
    assert!(rep.mdat_verified);
}

#[test]
fn t08_fragmented_moof_top_level_safe_noop() {
    let ftyp = build_ftyp();
    let mdat = box4(b"mdat", &[0x55; 512]);
    let moof = box4(b"moof", &[0xaa; 64]);
    let mut moov_body = build_mvhd();
    moov_body.extend_from_slice(&build_trak_with_stbl(&build_stco(&[])));
    let moov = box4(b"moov", &moov_body);

    let mut fmp4 = Vec::new();
    fmp4.extend_from_slice(&ftyp);
    fmp4.extend_from_slice(&mdat);
    fmp4.extend_from_slice(&moof);
    fmp4.extend_from_slice(&moov);

    let (out, rep) = relocate_bytes(&fmp4).expect("fragmented moof noop");
    assert_eq!(rep.status, RelocateStatus::FragmentedNoOp);
    assert!(rep.fragmented);
    assert_eq!(rep.offset_delta, 0);
    assert_eq!(out, fmp4);
    assert!(rep.mdat_verified);
}

#[test]
fn t09_fragmented_mvex_inside_moov_safe_noop() {
    let ftyp = build_ftyp();
    let mdat = box4(b"mdat", &[0x77; 512]);
    let mvex = box4(b"mvex", &[0u8; 16]);
    let mut moov_body = build_mvhd();
    moov_body.extend_from_slice(&build_trak_with_stbl(&build_stco(&[40])));
    moov_body.extend_from_slice(&mvex);
    let moov = box4(b"moov", &moov_body);

    let mut fmp4 = Vec::new();
    fmp4.extend_from_slice(&ftyp);
    fmp4.extend_from_slice(&mdat);
    fmp4.extend_from_slice(&moov);

    let (out, rep) = relocate_bytes(&fmp4).expect("fragmented mvex noop");
    assert_eq!(rep.status, RelocateStatus::FragmentedNoOp);
    assert!(rep.fragmented);
    assert_eq!(out, fmp4);
}

#[test]
fn t10_stco_u32_max_overflow_guard_rejects_cleanly() {
    let ftyp = build_ftyp();
    let mdat = box4(b"mdat", &[0x33; 512]);
    let near_4gib = u32::MAX - 8;
    let mut moov_body = build_mvhd();
    moov_body.extend_from_slice(&build_trak_with_stbl(&build_stco(&[40, near_4gib])));
    let moov = box4(b"moov", &moov_body);

    let mut mp4 = Vec::new();
    mp4.extend_from_slice(&ftyp);
    mp4.extend_from_slice(&mdat);
    mp4.extend_from_slice(&moov);

    let err = relocate_bytes(&mp4).expect_err("must reject >4 GiB stco overflow");
    assert_eq!(err.code, "STCO_OVERFLOW_NEEDS_CO64");
    assert!(err.message.contains("co64"));

    // Also verify relocate_file creates NO partial output file when overflow triggers
    let dir = temp_test_dir("overflow");
    let in_p = dir.join("in.mp4");
    let out_p = dir.join("out.mp4");
    fs::write(&in_p, &mp4).expect("write in");
    let ferr = relocate_file(&in_p, &out_p).expect_err("file overflow");
    assert_eq!(ferr.code, "STCO_OVERFLOW_NEEDS_CO64");
    assert!(!out_p.exists(), "overflow must fail before creating output file");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn t11_co64_beyond_4gib_patches_cleanly() {
    let ftyp = build_ftyp();
    let mdat = box4(b"mdat", &[0x44; 512]);
    let big_offset = (u32::MAX as u64) + 10_000;
    let mut moov_body = build_mvhd();
    moov_body.extend_from_slice(&build_trak_with_stbl(&build_co64(&[big_offset])));
    let moov = box4(b"moov", &moov_body);

    let mut mp4 = Vec::new();
    mp4.extend_from_slice(&ftyp);
    mp4.extend_from_slice(&mdat);
    mp4.extend_from_slice(&moov);

    let (fixed, rep) = relocate_bytes(&mp4).expect("co64 >4GiB ok");
    assert_eq!(rep.status, RelocateStatus::Relocated);
    assert_eq!(
        read_first_co64_entries(&fixed),
        vec![big_offset + moov.len() as u64]
    );
    assert!(rep.mdat_verified);
}

#[test]
fn t12_compressed_cmov_rejected_safely() {
    let ftyp = build_ftyp();
    let mdat = box4(b"mdat", &[0x11; 256]);
    let cmov = box4(b"cmov", &[0x78, 0x9c, 0x00, 0x00]);
    let moov = box4(b"moov", &cmov);

    let mut mp4 = Vec::new();
    mp4.extend_from_slice(&ftyp);
    mp4.extend_from_slice(&mdat);
    mp4.extend_from_slice(&moov);

    let err = relocate_bytes(&mp4).expect_err("cmov must fail safely");
    assert_eq!(err.code, "COMPRESSED_MOOV");
}

#[test]
fn t13_split_multi_mdat_before_and_after_moov() {
    let ftyp = build_ftyp();
    let p1 = make_pseudo_random_bytes(512, 1001);
    let p2 = make_pseudo_random_bytes(512, 2002);
    let mdat1 = box4(b"mdat", &p1);
    let mdat2 = box4(b"mdat", &p2);

    let off1 = (ftyp.len() + 8) as u32;
    // Placeholder to compute exact moov length first
    let sample_moov_body = {
        let mut b = build_mvhd();
        b.extend_from_slice(&build_trak_with_stbl(&build_stco(&[0, 0])));
        b
    };
    let moov_len = box4(b"moov", &sample_moov_body).len();
    let off2 = (ftyp.len() + mdat1.len() + moov_len + 8) as u32;

    let mut moov_body = build_mvhd();
    moov_body.extend_from_slice(&build_trak_with_stbl(&build_stco(&[off1, off2])));
    let moov = box4(b"moov", &moov_body);
    assert_eq!(moov.len(), moov_len);

    let mut mp4 = Vec::new();
    mp4.extend_from_slice(&ftyp);
    mp4.extend_from_slice(&mdat1);
    mp4.extend_from_slice(&moov);
    mp4.extend_from_slice(&mdat2);

    let (fixed, rep) = relocate_bytes(&mp4).expect("split mdat");
    assert_eq!(rep.status, RelocateStatus::Relocated);
    assert_eq!(rep.mdat_count, 2);
    assert!(rep.mdat_verified);
    // Entry 0 (inside mdat1) shifts by +moov_len; Entry 1 (inside mdat2 after moov) stays unchanged!
    assert_eq!(
        read_first_stco_entries(&fixed),
        vec![off1 + moov_len as u32, off2]
    );
}

#[test]
fn t14_no_ftyp_quicktime_mov_places_moov_at_zero() {
    let wide = box4(b"wide", &[]);
    let mdat = box4(b"mdat", &make_pseudo_random_bytes(512, 77));
    let off = (wide.len() + 8) as u32;
    let mut moov_body = build_mvhd();
    moov_body.extend_from_slice(&build_trak_with_stbl(&build_stco(&[off])));
    let moov = box4(b"moov", &moov_body);

    let mut mov = Vec::new();
    mov.extend_from_slice(&wide);
    mov.extend_from_slice(&mdat);
    mov.extend_from_slice(&moov);

    let (fixed, rep) = relocate_bytes(&mov).expect("no-ftyp mov");
    assert_eq!(rep.status, RelocateStatus::Relocated);
    assert_eq!(rep.moov_new_offset, 0);
    assert_eq!(read_first_stco_entries(&fixed), vec![off + moov.len() as u32]);
    assert!(rep.mdat_verified);
}

#[test]
fn t15_exact_mdat_byte_conservation_large_random_payload() {
    let mp4 = build_standard_tail_mp4(131_072);
    let (fixed, rep) = relocate_bytes(&mp4).expect("relocate 128KiB");

    let mut s1 = SliceSource(&mp4);
    let b1 = scan_top_boxes(&mut s1).unwrap();
    let m1 = b1.iter().find(|b| &b.tag == b"mdat").unwrap();
    let raw_before = &mp4[m1.payload_offset() as usize..(m1.offset + m1.size) as usize];

    let mut s2 = SliceSource(&fixed);
    let b2 = scan_top_boxes(&mut s2).unwrap();
    let m2 = b2.iter().find(|b| &b.tag == b"mdat").unwrap();
    let raw_after = &fixed[m2.payload_offset() as usize..(m2.offset + m2.size) as usize];

    assert_eq!(raw_before, raw_after);
    assert_eq!(sha256_hex(raw_before), rep.mdat_sha256_before);
    assert_eq!(sha256_hex(raw_after), rep.mdat_sha256_after);
    assert!(rep.mdat_verified);
}

#[test]
fn t16_malformed_truncated_cyclic_fuzz_safety() {
    let bad_inputs: Vec<&[u8]> = vec![
        b"",
        b"ftyp",
        b"\x89PNG\r\n\x1a\n00000000",
        b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81",
        b"RIFF\x24\x00\x00\x00WAVEfmt ",
        b"\x00\x00\x00\x04ftyp",             // size < 8
        b"\x00\x00\x00\x01ftyp\x00\x00\x00\x00\x00\x00\x00\x08", // largesize < 16
        b"\x00\x00\x00\x01ftyp\xff\xff\xff\xff\xff\xff\xff\xff", // largesize overflow
        b"\x00\x00\x00\xffftypisom",         // truncated box
        b"\x00\x00\x00\x08ftyp\x00\x00\x00\x08mdat", // no moov
        b"\x00\x00\x00\x08moov\x00\x00\x00\x08moov", // multiple moov
    ];
    for inp in bad_inputs {
        assert!(relocate_bytes(inp).is_err(), "should reject malformed input");
        assert!(check_bytes(inp).is_err());
    }

    // Truncated stco inside moov
    let mut bad_stco = vec![0, 0, 0, 16];
    bad_stco.extend_from_slice(b"stco");
    bad_stco.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 99]); // claims 99 entries, has 0
    let mut bad_mp4 = build_ftyp();
    bad_mp4.extend_from_slice(&box4(b"mdat", &[1, 2, 3, 4]));
    bad_mp4.extend_from_slice(&box4(b"moov", &build_trak_with_stbl(&bad_stco)));
    assert_eq!(relocate_bytes(&bad_mp4).unwrap_err().code, "TRUNCATED_STCO");

    // Deterministic mutation fuzz loop: 200 mutations must NEVER panic
    let valid = build_standard_tail_mp4(512);
    let mut state = 0x1234_5678_9abc_def0u64;
    for i in 0..200 {
        let mut mutated = valid.clone();
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let cut = (state as usize) % (mutated.len() + 1);
        if i % 3 == 0 {
            mutated.truncate(cut);
        } else {
            let idx = (state as usize) % mutated.len();
            mutated[idx] ^= ((state >> 8) & 0xff) as u8;
            if idx + 3 < mutated.len() {
                mutated[idx + 1] = ((state >> 16) & 0xff) as u8;
                mutated[idx + 2] = ((state >> 24) & 0xff) as u8;
            }
        }
        let _ = relocate_bytes(&mutated);
        let _ = check_bytes(&mutated);
    }
}

#[test]
fn t17_streaming_file_vs_in_memory_slice_byte_identical() {
    let mp4 = build_standard_tail_mp4(65_536);
    let (mem_out, mem_rep) = relocate_bytes(&mp4).expect("mem relocate");

    let dir = temp_test_dir("parity");
    let in_p = dir.join("tail.mp4");
    let out_p = dir.join("fixed.mp4");
    fs::write(&in_p, &mp4).expect("write");

    let file_rep = relocate_file(&in_p, &out_p).expect("file relocate");
    let disk_out = fs::read(&out_p).expect("read out");

    assert_eq!(mem_out, disk_out, "streaming file output must match in-memory output byte-for-byte");
    assert_eq!(
        report_to_json(&mem_rep),
        report_to_json(&file_rep),
        "JSON reports must be byte-identical"
    );

    let ver = verify_files(&in_p, &out_p).expect("verify");
    assert!(ver.mdat_verified);
    assert!(!ver.original_faststart);
    assert!(ver.fixed_faststart);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn t18_cli_in_place_dry_run_and_strict_gates() {
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_dee-faststart"));
    let dir = temp_test_dir("cli");
    let orig = build_standard_tail_mp4(8192);
    let src_p = dir.join("clip.mp4");
    let out_p = dir.join("clip-fixed.mp4");
    fs::write(&src_p, &orig).expect("write clip");

    // 1. check --strict exits 2 on tail-moov
    let st = Command::new(&bin)
        .args(["check", src_p.to_str().unwrap(), "--strict", "--json"])
        .output()
        .expect("run check");
    assert_eq!(st.status.code(), Some(2));
    let body = String::from_utf8(st.stdout).unwrap();
    assert!(body.contains("\"ok\":true"));
    assert!(body.contains("\"status\":\"relocated\""));

    // 2. fix --dry-run does not modify input
    let st_dry = Command::new(&bin)
        .args(["fix", src_p.to_str().unwrap(), "--dry-run", "--json"])
        .output()
        .expect("run dry-run");
    assert!(st_dry.status.success());
    assert_eq!(fs::read(&src_p).unwrap(), orig);

    // 3. fix <in> <out> succeeds, refuses second write without --force
    let st_fix = Command::new(&bin)
        .args(["fix", src_p.to_str().unwrap(), out_p.to_str().unwrap(), "--json"])
        .output()
        .expect("run fix");
    assert!(st_fix.status.success());
    let st_dup = Command::new(&bin)
        .args(["fix", src_p.to_str().unwrap(), out_p.to_str().unwrap(), "--json"])
        .output()
        .expect("run dup fix");
    assert_eq!(st_dup.status.code(), Some(1));
    assert!(String::from_utf8(st_dup.stdout)
        .unwrap()
        .contains("OUTPUT_EXISTS"));

    // 4. verify <orig> <fixed> exits 0
    let st_ver = Command::new(&bin)
        .args(["verify", src_p.to_str().unwrap(), out_p.to_str().unwrap(), "--json"])
        .output()
        .expect("run verify");
    assert!(st_ver.status.success());
    assert!(String::from_utf8(st_ver.stdout)
        .unwrap()
        .contains("\"mdat_verified\":true"));

    // 5. fix --in-place atomically converts src_p, then check --strict exits 0
    let st_ip = Command::new(&bin)
        .args(["fix", src_p.to_str().unwrap(), "--in-place", "--json"])
        .output()
        .expect("run in-place");
    assert!(st_ip.status.success());
    assert_eq!(fs::read(&src_p).unwrap(), fs::read(&out_p).unwrap());
    let st_ok = Command::new(&bin)
        .args(["check", src_p.to_str().unwrap(), "--strict", "--json"])
        .output()
        .expect("run check after");
    assert_eq!(st_ok.status.code(), Some(0));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn t19_cli_vs_wasm_byte_identical_output_parity() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let wasm_path = manifest_dir
        .join("target")
        .join("wasm32-unknown-unknown")
        .join("wasm-release")
        .join("dee_faststart.wasm");
    if !wasm_path.exists() {
        // When running plain `cargo test` before WASM build, still validate CLI-vs-lib parity.
        let tail = build_standard_tail_mp4(4096);
        let (lib_bytes, lib_rep) = relocate_bytes(&tail).expect("lib");
        let dir = temp_test_dir("cli-parity-fallback");
        let in_p = dir.join("in.mp4");
        let out_p = dir.join("out.mp4");
        fs::write(&in_p, &tail).unwrap();
        let bin = PathBuf::from(env!("CARGO_BIN_EXE_dee-faststart"));
        let res = Command::new(&bin)
            .args(["fix", in_p.to_str().unwrap(), out_p.to_str().unwrap(), "--json"])
            .output()
            .expect("cli");
        assert!(res.status.success());
        assert_eq!(fs::read(&out_p).unwrap(), lib_bytes);
        assert_eq!(
            String::from_utf8(res.stdout).unwrap().trim(),
            report_to_json(&lib_rep)
        );
        let _ = fs::remove_dir_all(&dir);
        return;
    }

    // Build 3 distinct fixtures: tail-moov, already-faststart, multi-track stco+co64
    let f1 = build_standard_tail_mp4(4096);
    let (f2, _) = relocate_bytes(&f1).unwrap();
    let f3 = {
        let ftyp = build_ftyp();
        let mdat = box4(b"mdat", &make_pseudo_random_bytes(3072, 555));
        let base = (ftyp.len() + 8) as u64;
        let mut body = build_mvhd();
        body.extend_from_slice(&build_trak_with_stbl(&build_stco(&[base as u32, (base + 512) as u32])));
        body.extend_from_slice(&build_trak_with_stbl(&build_co64(&[base + 1024, base + 2048])));
        let moov = box4(b"moov", &body);
        let mut v = Vec::new();
        v.extend_from_slice(&ftyp);
        v.extend_from_slice(&mdat);
        v.extend_from_slice(&moov);
        v
    };

    let dir = temp_test_dir("wasm-parity");
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_dee-faststart"));

    let js = r#"
const fs = require('fs');
const [wasmPath, inPath, outBinPath, outJsonPath] = process.argv.slice(2);
(async () => {
  const wasmBytes = fs.readFileSync(wasmPath);
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const e = instance.exports;
  const inp = fs.readFileSync(inPath);
  const ptr = e.wasm_alloc(inp.length);
  new Uint8Array(e.memory.buffer, ptr, inp.length).set(inp);
  const ok = e.wasm_relocate_mp4(ptr, inp.length);
  const rPtr = e.wasm_report_ptr();
  const rLen = e.wasm_report_len();
  const reportStr = Buffer.from(new Uint8Array(e.memory.buffer, rPtr, rLen)).toString('utf8');
  fs.writeFileSync(outJsonPath, reportStr);
  if (ok === 1) {
    const oPtr = e.wasm_output_ptr();
    const oLen = e.wasm_output_len();
    const fixed = Buffer.from(new Uint8Array(e.memory.buffer, oPtr, oLen));
    fs.writeFileSync(outBinPath, fixed);
  }
  e.wasm_free_buffers();
  e.wasm_dealloc(ptr, inp.length);
  process.exit(ok === 1 ? 0 : 2);
})();
"#;
    let runner_js = dir.join("run_wasm.js");
    fs::write(&runner_js, js).unwrap();

    for (idx, fixture) in [f1, f2, f3].iter().enumerate() {
        let in_p = dir.join(format!("fix_{idx}_in.mp4"));
        let cli_out_p = dir.join(format!("fix_{idx}_cli.mp4"));
        let wasm_out_p = dir.join(format!("fix_{idx}_wasm.mp4"));
        let wasm_json_p = dir.join(format!("fix_{idx}_wasm.json"));
        fs::write(&in_p, fixture).unwrap();

        let cli_res = Command::new(&bin)
            .args(["fix", in_p.to_str().unwrap(), cli_out_p.to_str().unwrap(), "--json"])
            .output()
            .expect("cli fix");
        assert!(cli_res.status.success(), "CLI failed on fixture {idx}");
        let cli_json = String::from_utf8(cli_res.stdout).unwrap();
        let cli_bytes = fs::read(&cli_out_p).unwrap();

        let node_res = Command::new("node")
            .args([
                runner_js.to_str().unwrap(),
                wasm_path.to_str().unwrap(),
                in_p.to_str().unwrap(),
                wasm_out_p.to_str().unwrap(),
                wasm_json_p.to_str().unwrap(),
            ])
            .output()
            .expect("node wasm");
        assert!(
            node_res.status.success(),
            "WASM failed on fixture {idx}: {}",
            String::from_utf8_lossy(&node_res.stderr)
        );
        let wasm_json = fs::read_to_string(&wasm_json_p).unwrap();
        let wasm_bytes = fs::read(&wasm_out_p).unwrap();

        assert_eq!(
            cli_bytes, wasm_bytes,
            "Fixture {idx}: CLI and WASM output MP4 bytes MUST be 100% identical!"
        );
        assert_eq!(
            cli_json.trim(),
            wasm_json.trim(),
            "Fixture {idx}: CLI and WASM JSON reports MUST be 100% identical!"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn t20_cli_temp_file_and_symlink_safety() {
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_dee-faststart"));
    let dir = temp_test_dir("symlink-safety");
    let orig = build_standard_tail_mp4(4096);
    let src_p = dir.join("clip.mp4");
    fs::write(&src_p, &orig).expect("write clip");

    let victim = dir.join("victim.txt");
    fs::write(&victim, b"SENSITIVE_TARGET").expect("write victim");

    #[cfg(unix)]
    {
        // 1. Pre-existing symlink (both live and dangling) at explicit output path without --force must not be clobbered
        let live_link = dir.join("out-live.mp4");
        std::os::unix::fs::symlink(&victim, &live_link).expect("symlink live");
        let res_live = Command::new(&bin)
            .args(["fix", src_p.to_str().unwrap(), live_link.to_str().unwrap(), "--json"])
            .output()
            .expect("run fix live link");
        assert_eq!(res_live.status.code(), Some(1));
        assert!(String::from_utf8(res_live.stdout)
            .unwrap()
            .contains("OUTPUT_EXISTS"));
        assert_eq!(fs::read(&victim).unwrap(), b"SENSITIVE_TARGET");

        let dangling_target = dir.join("dangling-target.txt");
        let dangling_link = dir.join("out-dangling.mp4");
        std::os::unix::fs::symlink(&dangling_target, &dangling_link).expect("symlink dangling");
        let res_dang = Command::new(&bin)
            .args(["fix", src_p.to_str().unwrap(), dangling_link.to_str().unwrap(), "--json"])
            .output()
            .expect("run fix dangling link");
        assert_eq!(res_dang.status.code(), Some(1));
        assert!(String::from_utf8(res_dang.stdout)
            .unwrap()
            .contains("OUTPUT_EXISTS"));
        assert!(!dangling_target.exists(), "dangling symlink target must not be created");

        // 2. Pre-existing sibling temp symlink must remain untouched during --in-place
        let sibling_link = dir.join(".clip.mp4.faststart.0.tmp");
        std::os::unix::fs::symlink(&victim, &sibling_link).expect("symlink sibling");
    }

    // 3. --in-place succeeds cleanly, preserves victim, and leaves no newly created .tmp files
    let res_ip = Command::new(&bin)
        .args(["fix", src_p.to_str().unwrap(), "--in-place", "--json"])
        .output()
        .expect("run in-place");
    assert!(res_ip.status.success());
    assert_eq!(fs::read(&victim).unwrap(), b"SENSITIVE_TARGET");

    // 4. --in-place on failing input (stco overflow) cleans up any temp file and leaves no stray .tmp files
    let bad_p = dir.join("overflow.mp4");
    let ftyp = build_ftyp();
    let mdat = box4(b"mdat", &[0x33; 512]);
    let mut moov_body = build_mvhd();
    moov_body.extend_from_slice(&build_trak_with_stbl(&build_stco(&[40, u32::MAX - 8])));
    let mut bad_mp4 = Vec::new();
    bad_mp4.extend_from_slice(&ftyp);
    bad_mp4.extend_from_slice(&mdat);
    bad_mp4.extend_from_slice(&box4(b"moov", &moov_body));
    fs::write(&bad_p, &bad_mp4).expect("write overflow");

    let res_bad = Command::new(&bin)
        .args(["fix", bad_p.to_str().unwrap(), "--in-place", "--json"])
        .output()
        .expect("run overflow in-place");
    assert_eq!(res_bad.status.code(), Some(1));
    for entry in fs::read_dir(&dir).expect("read dir") {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with(".overflow.mp4.faststart."),
            "stray temp file left after failed --in-place: {name}"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}
