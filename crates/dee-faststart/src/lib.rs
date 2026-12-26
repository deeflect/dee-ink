//! `faststart-rs` (`dee-faststart`): Zero-dependency pure-Rust MP4/MOV `faststart` relocator.
//!
//! Moves `moov` immediately after `ftyp` and patches every `stco` (32-bit, with `u32::MAX`
//! >4 GiB overflow guard) and `co64` (64-bit) chunk offset with bit-exact SHA-256 `mdat`
//! payload conservation. `#![forbid(unsafe_code)]` on all native targets and `<20 KiB`
//! gzipped `no_std` WebAssembly with byte-identical output.

#![cfg_attr(target_arch = "wasm32", no_std)]
#![cfg_attr(not(target_arch = "wasm32"), forbid(unsafe_code))]

extern crate alloc;

pub mod json;
pub mod mp4;
pub mod sha256;
#[cfg(target_arch = "wasm32")]
mod wasm;

use alloc::string::String;
use alloc::vec::Vec;

pub use json::{error_json, faststart_error_json, report_to_json};
pub use mp4::{
    check_bytes, relocate_bytes, scan_top_boxes, BoxSource, FaststartError, RelocateReport,
    RelocateStatus, SampleShift, SliceSource, TopBox,
};
#[cfg(not(target_arch = "wasm32"))]
pub use mp4::{
    check_file, relocate_file, relocate_file_exclusive, relocate_to_file, verify_files, FileSource,
    VerifyReport,
};
pub use sha256::{sha256_hex, Sha256};

/// Checks an in-memory MP4/MOV buffer and returns a deterministic `FRAMEWORK.md` JSON envelope.
pub fn check_mp4_json(data: &[u8]) -> String {
    match check_bytes(data) {
        Ok(rep) => report_to_json(&rep),
        Err(err) => faststart_error_json(&err),
    }
}

/// Relocates an in-memory MP4/MOV buffer and returns `(Option<fixed_bytes>, json_envelope)`.
pub fn relocate_mp4_with_json(data: &[u8]) -> (Option<Vec<u8>>, String) {
    match relocate_bytes(data) {
        Ok((bytes, rep)) => (Some(bytes), report_to_json(&rep)),
        Err(err) => (None, faststart_error_json(&err)),
    }
}
