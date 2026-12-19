//! Isolated `no_std` WASM allocator, panic handler, and zero-glue C ABI exports.
//! All `unsafe` code in the crate is strictly confined to this `wasm32`-only module.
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

use crate::{analyze_json, export_sbom_json};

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
    let bytes = s.into_bytes();
    let len = bytes.len() as u32;
    unsafe {
        RESULT_BUF = bytes;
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

#[no_mangle]
pub extern "C" fn alloc(size: usize) -> *mut u8 {
    let sz = size.max(1);
    let layout = match Layout::from_size_align(sz, 16) {
        Ok(l) => l,
        Err(_) => return ptr::null_mut(),
    };
    unsafe { heap_alloc(layout) }
}

#[no_mangle]
pub extern "C" fn dealloc(ptr: *mut u8, size: usize) {
    if ptr.is_null() {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(size.max(1), 16) {
        unsafe { heap_dealloc(ptr, layout) };
    }
}

#[no_mangle]
pub extern "C" fn result_ptr() -> *const u8 {
    unsafe {
        let p = core::ptr::addr_of!(RESULT_BUF);
        (*p).as_ptr()
    }
}

#[no_mangle]
pub extern "C" fn result_len() -> u32 {
    unsafe {
        let p = core::ptr::addr_of!(RESULT_BUF);
        (*p).len() as u32
    }
}

#[no_mangle]
pub extern "C" fn audit_lockfile(
    data_ptr: *const u8,
    data_len: usize,
    name_ptr: *const u8,
    name_len: usize,
) -> u32 {
    let data = unsafe { read_bytes(data_ptr, data_len) };
    let name_bytes = unsafe { read_bytes(name_ptr, name_len) };
    let hint = core::str::from_utf8(name_bytes).unwrap_or("");
    set_result(analyze_json(data, hint))
}

#[no_mangle]
pub extern "C" fn export_sbom(
    data_ptr: *const u8,
    data_len: usize,
    name_ptr: *const u8,
    name_len: usize,
) -> u32 {
    let data = unsafe { read_bytes(data_ptr, data_len) };
    let name_bytes = unsafe { read_bytes(name_ptr, name_len) };
    let hint = core::str::from_utf8(name_bytes).unwrap_or("");
    set_result(export_sbom_json(data, hint))
}
