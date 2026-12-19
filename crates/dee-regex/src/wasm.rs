//! Isolated `no_std` WASM allocator, panic handler, and zero-glue linear-memory FFI exports.
//! All `unsafe` code in the entire crate is confined strictly to this wasm32-only module.
#![cfg(target_arch = "wasm32")]

use alloc::alloc::{alloc as heap_alloc, dealloc as heap_dealloc};
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::arch::wasm32;
use core::cell::UnsafeCell;
use core::panic::PanicInfo;
use core::ptr;
use core::slice;

use crate::{analyze_json, match_json, stress_json};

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

fn is_valid_utf8(b: &[u8]) -> bool {
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let n = if c < 0x80 {
            1
        } else if (0xc2..=0xdf).contains(&c) {
            2
        } else if (0xe0..=0xef).contains(&c) {
            3
        } else if (0xf0..=0xf4).contains(&c) {
            4
        } else {
            return false;
        };
        if i + n > b.len() {
            return false;
        }
        for k in 1..n {
            if (b[i + k] & 0xc0) != 0x80 {
                return false;
            }
        }
        if (n == 3 && ((c == 0xe0 && b[i + 1] < 0xa0) || (c == 0xed && b[i + 1] >= 0xa0)))
            || (n == 4 && ((c == 0xf0 && b[i + 1] < 0x90) || (c == 0xf4 && b[i + 1] >= 0x90)))
        {
            return false;
        }
        i += n;
    }
    true
}

unsafe fn read_str<'a>(ptr: *const u8, len: usize) -> &'a str {
    if ptr.is_null() || len == 0 {
        return "";
    }
    let bytes = slice::from_raw_parts(ptr, len);
    if is_valid_utf8(bytes) {
        core::str::from_utf8_unchecked(bytes)
    } else {
        ""
    }
}

unsafe fn store_result(json: alloc::string::String) -> u32 {
    let buf = &mut *ptr::addr_of_mut!(RESULT_BUF);
    *buf = json.into_bytes();
    buf.len() as u32
}

#[no_mangle]
pub extern "C" fn wasm_analyze(
    pat_ptr: *const u8,
    pat_len: usize,
    flags_ptr: *const u8,
    flags_len: usize,
) -> u32 {
    unsafe {
        let pat = read_str(pat_ptr, pat_len);
        let flags = read_str(flags_ptr, flags_len);
        store_result(analyze_json(pat, flags))
    }
}

#[no_mangle]
pub extern "C" fn wasm_match(
    pat_ptr: *const u8,
    pat_len: usize,
    flags_ptr: *const u8,
    flags_len: usize,
    text_ptr: *const u8,
    text_len: usize,
) -> u32 {
    unsafe {
        let pat = read_str(pat_ptr, pat_len);
        let flags = read_str(flags_ptr, flags_len);
        let text = read_str(text_ptr, text_len);
        store_result(match_json(pat, flags, text))
    }
}

#[no_mangle]
pub extern "C" fn wasm_stress(
    pat_ptr: *const u8,
    pat_len: usize,
    flags_ptr: *const u8,
    flags_len: usize,
    pump_ptr: *const u8,
    pump_len: usize,
    repeat: u32,
    suffix_ptr: *const u8,
    suffix_len: usize,
) -> u32 {
    unsafe {
        let pat = read_str(pat_ptr, pat_len);
        let flags = read_str(flags_ptr, flags_len);
        let pump = read_str(pump_ptr, pump_len);
        let suffix = read_str(suffix_ptr, suffix_len);
        store_result(stress_json(pat, flags, pump, repeat, suffix))
    }
}
