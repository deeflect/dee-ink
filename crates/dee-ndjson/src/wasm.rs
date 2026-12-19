//! Isolated `no_std` WASM allocator, panic handler, and zero-glue FFI exports.
//! All `unsafe` code in the entire crate is strictly confined to this wasm32-only module.
#![cfg(target_arch = "wasm32")]

use alloc::alloc::{alloc as heap_alloc, dealloc as heap_dealloc};
use alloc::string::String;
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::arch::wasm32;
use core::cell::UnsafeCell;
use core::panic::PanicInfo;
use core::ptr;
use core::slice;

use crate::query::{
    error_json, format_agg_json, format_filter_json, format_schema_json, format_spikes_json,
    parse_where, AggConfig, FilterConfig, FilterFormat, SpikesConfig,
};
use crate::util::{parse_f64, parse_i64};
use crate::{run_agg, run_filter, run_schema, run_spikes};

#[panic_handler]
fn on_panic(_info: &PanicInfo) -> ! {
    wasm32::unreachable()
}

#[repr(C)]
struct Block {
    size: usize,
    next: *mut Block,
}

const HDR: usize = 16;

struct MiniAlloc {
    free_head: UnsafeCell<*mut Block>,
}

unsafe impl Sync for MiniAlloc {}

#[global_allocator]
static ALLOC: MiniAlloc = MiniAlloc {
    free_head: UnsafeCell::new(ptr::null_mut()),
};

#[inline]
fn align_up(n: usize, align: usize) -> usize {
    let a = align.max(16);
    (n + a - 1) & !(a - 1)
}

unsafe impl GlobalAlloc for MiniAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let need = align_up(layout.size().max(16) + HDR, layout.align());
        let head_ptr = self.free_head.get();

        let mut prev: *mut *mut Block = head_ptr;
        let mut cur = *head_ptr;
        while !cur.is_null() {
            let sz = (*cur).size;
            if sz >= need {
                if sz >= need + HDR + 32 {
                    let rem = (cur as *mut u8).add(need) as *mut Block;
                    (*rem).size = sz - need;
                    (*rem).next = (*cur).next;
                    (*cur).size = need;
                    *prev = rem;
                } else {
                    *prev = (*cur).next;
                }
                return (cur as *mut u8).add(HDR);
            }
            prev = &mut (*cur).next;
            cur = (*cur).next;
        }

        let pages = (need + 65535) / 65536;
        let old_pages = wasm32::memory_grow(0, pages);
        if old_pages == usize::MAX {
            return ptr::null_mut();
        }
        let base = (old_pages * 65536) as *mut u8;
        let total = pages * 65536;
        let blk = base as *mut Block;
        (*blk).size = need;
        if total >= need + HDR + 32 {
            let rem = base.add(need) as *mut Block;
            (*rem).size = total - need;
            (*rem).next = *head_ptr;
            *head_ptr = rem;
        } else {
            (*blk).size = total;
        }
        base.add(HDR)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        if ptr.is_null() {
            return;
        }
        let blk = ptr.sub(HDR) as *mut Block;
        let head_ptr = self.free_head.get();
        let mut prev: *mut *mut Block = head_ptr;
        let mut cur = *head_ptr;
        while !cur.is_null() && cur < blk {
            prev = &mut (*cur).next;
            cur = (*cur).next;
        }
        (*blk).next = cur;
        if !cur.is_null() && (blk as *mut u8).add((*blk).size) == cur as *mut u8 {
            (*blk).size += (*cur).size;
            (*blk).next = (*cur).next;
        }
        if prev != head_ptr {
            let prev_blk =
                ((prev as *mut u8).sub(core::mem::offset_of!(Block, next))) as *mut Block;
            if (prev_blk as *mut u8).add((*prev_blk).size) == blk as *mut u8 {
                (*prev_blk).size += (*blk).size;
                (*prev_blk).next = (*blk).next;
                return;
            }
        }
        *prev = blk;
    }
}

static mut RESULT_BUF: Vec<u8> = Vec::new();

fn set_result(s: String) -> u32 {
    let out = s.into_bytes();
    let len = out.len() as u32;
    unsafe {
        RESULT_BUF = out;
    }
    len
}

#[inline]
unsafe fn read_bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 {
        &[]
    } else {
        slice::from_raw_parts(ptr, len)
    }
}

struct WasmParams<'a> {
    group_by: &'a str,
    metric: &'a str,
    ts_field: &'a str,
    error_field: &'a str,
    bucket_sec: i64,
    z_threshold: f64,
    wheres: Vec<crate::query::WhereClause>,
    select: Vec<String>,
    format: FilterFormat,
    limit: usize,
    raw_text: bool,
}

#[inline(never)]
fn parse_params<'a>(bytes: &'a [u8]) -> Result<WasmParams<'a>, String> {
    let mut p = WasmParams {
        group_by: "",
        metric: "latency_ms",
        ts_field: "ts",
        error_field: "status",
        bucket_sec: 60,
        z_threshold: 3.0,
        wheres: Vec::new(),
        select: Vec::new(),
        format: FilterFormat::Ndjson,
        limit: 0,
        raw_text: false,
    };
    let Ok(text) = core::str::from_utf8(bytes) else {
        return Ok(p);
    };
    for line in text.lines() {
        let Some((rk, rv)) = line.trim().split_once('=') else {
            continue;
        };
        let k = rk.trim();
        let v = rv.trim();
        match k {
            "group_by" => p.group_by = v,
            "metric" if !v.is_empty() => p.metric = v,
            "ts" if !v.is_empty() => p.ts_field = v,
            "error_field" => p.error_field = v,
            "bucket_sec" => {
                if let Some(n) = parse_i64(v.as_bytes()) {
                    if n >= 1 {
                        p.bucket_sec = n;
                    }
                }
            }
            "z_threshold" => {
                if let Some(f) = parse_f64(v.as_bytes()) {
                    if f > 0.0 {
                        p.z_threshold = f;
                    }
                }
            }
            "where" if !v.is_empty() => p.wheres.push(parse_where(v)?),
            "select" => {
                for part in v.split(',') {
                    let s = part.trim();
                    if !s.is_empty() {
                        p.select.push(String::from(s));
                    }
                }
            }
            "format" => {
                p.format = if v.eq_ignore_ascii_case("csv") {
                    FilterFormat::Csv
                } else {
                    FilterFormat::Ndjson
                };
            }
            "limit" => {
                if let Some(n) = parse_i64(v.as_bytes()) {
                    if n >= 0 {
                        p.limit = n as usize;
                    }
                }
            }
            "mode" => p.raw_text = v.eq_ignore_ascii_case("raw"),
            _ => {}
        }
    }
    Ok(p)
}

#[no_mangle]
pub extern "C" fn wasm_version() -> u32 {
    1
}

#[no_mangle]
pub extern "C" fn wasm_alloc(len: usize) -> *mut u8 {
    let sz = len.max(1);
    let Ok(layout) = Layout::from_size_align(sz, 16) else {
        return ptr::null_mut();
    };
    unsafe { heap_alloc(layout) }
}

#[no_mangle]
pub extern "C" fn wasm_dealloc(ptr: *mut u8, len: usize) {
    if ptr.is_null() {
        return;
    }
    let sz = len.max(1);
    if let Ok(layout) = Layout::from_size_align(sz, 16) {
        unsafe { heap_dealloc(ptr, layout) };
    }
}

#[no_mangle]
pub extern "C" fn wasm_result_ptr() -> *const u8 {
    unsafe { (*ptr::addr_of!(RESULT_BUF)).as_ptr() }
}

#[no_mangle]
pub extern "C" fn wasm_result_len() -> u32 {
    unsafe { (*ptr::addr_of!(RESULT_BUF)).len() as u32 }
}

#[no_mangle]
pub extern "C" fn wasm_schema(data_ptr: *const u8, data_len: usize) -> u32 {
    let data = unsafe { read_bytes(data_ptr, data_len) };
    set_result(format_schema_json(&run_schema(data, 1)))
}

#[no_mangle]
pub extern "C" fn wasm_agg(
    data_ptr: *const u8,
    data_len: usize,
    params_ptr: *const u8,
    params_len: usize,
) -> u32 {
    let data = unsafe { read_bytes(data_ptr, data_len) };
    let p = match parse_params(unsafe { read_bytes(params_ptr, params_len) }) {
        Ok(p) => p,
        Err(e) => return set_result(error_json("INVALID_WHERE", &e)),
    };
    let group_by = if p.group_by.is_empty() || p.group_by == "*" {
        None
    } else {
        Some(String::from(p.group_by))
    };
    let cfg = AggConfig {
        group_by,
        metric: String::from(p.metric),
        wheres: p.wheres,
    };
    set_result(format_agg_json(&run_agg(data, &cfg, 1)))
}

#[no_mangle]
pub extern "C" fn wasm_spikes(
    data_ptr: *const u8,
    data_len: usize,
    params_ptr: *const u8,
    params_len: usize,
) -> u32 {
    let data = unsafe { read_bytes(data_ptr, data_len) };
    let p = match parse_params(unsafe { read_bytes(params_ptr, params_len) }) {
        Ok(p) => p,
        Err(e) => return set_result(error_json("INVALID_WHERE", &e)),
    };
    let cfg = SpikesConfig {
        ts_field: String::from(p.ts_field),
        metric: String::from(p.metric),
        error_field: String::from(p.error_field),
        bucket_sec: p.bucket_sec,
        z_threshold: p.z_threshold,
        wheres: p.wheres,
    };
    set_result(format_spikes_json(&run_spikes(data, &cfg, 1)))
}

#[no_mangle]
pub extern "C" fn wasm_filter(
    data_ptr: *const u8,
    data_len: usize,
    params_ptr: *const u8,
    params_len: usize,
) -> u32 {
    let data = unsafe { read_bytes(data_ptr, data_len) };
    let p = match parse_params(unsafe { read_bytes(params_ptr, params_len) }) {
        Ok(p) => p,
        Err(e) => return set_result(error_json("INVALID_WHERE", &e)),
    };
    let cfg = FilterConfig {
        wheres: p.wheres,
        select: p.select,
        format: p.format,
        limit: p.limit,
    };
    let rep = run_filter(data, &cfg, 1);
    if p.raw_text {
        set_result(rep.output)
    } else {
        set_result(format_filter_json(&rep))
    }
}
