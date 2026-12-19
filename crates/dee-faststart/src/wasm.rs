//! Isolated `no_std` WASM allocator, panic handler, and zero-glue linear-memory FFI exports.
//! All `unsafe` code in this crate is confined strictly to this `wasm32`-only module.
#![cfg(target_arch = "wasm32")]

use alloc::alloc::{alloc as heap_alloc, dealloc as heap_dealloc};
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::arch::wasm32;
use core::cell::UnsafeCell;
use core::panic::PanicInfo;
use core::ptr;
use core::slice;

use crate::{check_mp4_json, relocate_mp4_with_json};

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

static mut REPORT_BUF: Vec<u8> = Vec::new();
static mut OUTPUT_BUF: Vec<u8> = Vec::new();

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
pub extern "C" fn wasm_report_ptr() -> *const u8 {
    unsafe { (*ptr::addr_of!(REPORT_BUF)).as_ptr() }
}

#[no_mangle]
pub extern "C" fn wasm_report_len() -> u32 {
    unsafe { (*ptr::addr_of!(REPORT_BUF)).len() as u32 }
}

#[no_mangle]
pub extern "C" fn wasm_output_ptr() -> *const u8 {
    unsafe { (*ptr::addr_of!(OUTPUT_BUF)).as_ptr() }
}

#[no_mangle]
pub extern "C" fn wasm_output_len() -> u32 {
    unsafe { (*ptr::addr_of!(OUTPUT_BUF)).len() as u32 }
}

#[no_mangle]
pub extern "C" fn wasm_free_buffers() {
    unsafe {
        REPORT_BUF = Vec::new();
        OUTPUT_BUF = Vec::new();
    }
}

/// Checks an MP4/MOV buffer without producing an output file. Returns JSON report byte length.
#[no_mangle]
pub extern "C" fn wasm_check_mp4(ptr: *const u8, len: usize) -> u32 {
    let bytes: &[u8] = if ptr.is_null() || len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(ptr, len) }
    };
    let json = check_mp4_json(bytes).into_bytes();
    let out_len = json.len() as u32;
    unsafe {
        OUTPUT_BUF = Vec::new();
        REPORT_BUF = json;
    }
    out_len
}

/// Relocates an MP4/MOV buffer in WASM memory.
/// Returns `1` on success (`OUTPUT_BUF` holds fixed MP4, `REPORT_BUF` holds JSON report),
/// or `0` on error (`OUTPUT_BUF` empty, `REPORT_BUF` holds JSON error envelope).
#[no_mangle]
pub extern "C" fn wasm_relocate_mp4(ptr: *const u8, len: usize) -> u32 {
    let bytes: &[u8] = if ptr.is_null() || len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(ptr, len) }
    };
    let (maybe_out, json) = relocate_mp4_with_json(bytes);
    unsafe {
        REPORT_BUF = json.into_bytes();
        match maybe_out {
            Some(out) => {
                OUTPUT_BUF = out;
                1
            }
            None => {
                OUTPUT_BUF = Vec::new();
                0
            }
        }
    }
}
