//! Isolated `no_std` WASM allocator, panic handler, and zero-glue linear-memory FFI exports.
//! All `unsafe` code in the entire crate is confined strictly to this wasm32-only module.

#[cfg(target_arch = "wasm32")]
use alloc::alloc::{alloc as heap_alloc, dealloc as heap_dealloc};
#[cfg(target_arch = "wasm32")]
use alloc::vec::Vec;
#[cfg(target_arch = "wasm32")]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(target_arch = "wasm32")]
use core::arch::wasm32;
use core::cell::UnsafeCell;
#[cfg(target_arch = "wasm32")]
use core::panic::PanicInfo;
use core::ptr;
#[cfg(target_arch = "wasm32")]
use core::slice;

#[cfg(target_arch = "wasm32")]
use crate::{analyze_json, match_json, stress_json};

#[cfg(target_arch = "wasm32")]
#[panic_handler]
fn on_panic(_info: &PanicInfo) -> ! {
    wasm32::unreachable()
}

const MIN_ALIGN: usize = 16;
const HDR: usize = 16;
const MIN_BLOCK: usize = 32;
const PAGE_SIZE: usize = 65536;

#[repr(C)]
struct Block {
    size: usize,
    next: *mut Block,
}

#[repr(C)]
struct AllocMeta {
    raw_base: *mut u8,
    raw_size: usize,
}

const _: () = assert!(core::mem::size_of::<Block>() <= MIN_BLOCK);
const _: () = assert!(core::mem::align_of::<Block>() <= MIN_ALIGN);
const _: () = assert!(core::mem::size_of::<AllocMeta>() <= HDR);
const _: () = assert!(core::mem::align_of::<AllocMeta>() <= MIN_ALIGN);

struct MiniAlloc {
    free_head: UnsafeCell<*mut Block>,
}

unsafe impl Sync for MiniAlloc {}

#[cfg(target_arch = "wasm32")]
#[global_allocator]
static ALLOC: MiniAlloc = MiniAlloc::new();

#[inline]
fn checked_align_up(n: usize, align: usize) -> Option<usize> {
    if !align.is_power_of_two() {
        return None;
    }
    let mask = align - 1;
    n.checked_add(mask).map(|v| v & !mask)
}

#[inline]
fn checked_grow_region(old_pages: usize, pages: usize) -> Option<(usize, usize)> {
    if old_pages == 0 || old_pages == usize::MAX || pages == 0 {
        return None;
    }
    let base = old_pages.checked_mul(PAGE_SIZE)?;
    let total = pages.checked_mul(PAGE_SIZE)?;
    if total > isize::MAX as usize {
        return None;
    }
    let _end = base.checked_add(total)?;
    Some((base, total))
}

#[inline]
fn place_in_block(
    blk_addr: usize,
    blk_size: usize,
    payload_aligned: usize,
    eff_align: usize,
) -> Option<(usize, usize)> {
    let after_hdr = blk_addr.checked_add(HDR)?;
    let user_addr = checked_align_up(after_hdr, eff_align)?;
    let end_addr = user_addr.checked_add(payload_aligned)?;
    let used_raw = end_addr.checked_sub(blk_addr)?;
    if used_raw < MIN_BLOCK || used_raw > blk_size || used_raw > isize::MAX as usize {
        return None;
    }
    Some((user_addr, used_raw))
}

impl MiniAlloc {
    const fn new() -> Self {
        Self {
            free_head: UnsafeCell::new(ptr::null_mut()),
        }
    }

    unsafe fn alloc_with_grow<F>(&self, size: usize, align: usize, mut grow: F) -> *mut u8
    where
        F: FnMut(usize) -> *mut u8,
    {
        if !align.is_power_of_two() {
            return ptr::null_mut();
        }
        let eff_align = align.max(MIN_ALIGN);
        let min_payload = size.max(MIN_ALIGN);
        let Some(payload_aligned) = checked_align_up(min_payload, MIN_ALIGN) else {
            return ptr::null_mut();
        };
        if payload_aligned > isize::MAX as usize {
            return ptr::null_mut();
        }

        let head_ptr = self.free_head.get();
        let mut prev_link: *mut *mut Block = head_ptr;
        let mut cur: *mut Block = *head_ptr;
        while !cur.is_null() {
            let sz = (*cur).size;
            let next_free = (*cur).next;
            let cur_addr = cur as usize;
            if let Some((user_addr, used_raw)) =
                place_in_block(cur_addr, sz, payload_aligned, eff_align)
            {
                *prev_link = next_free;
                return self.carve_block(cur.cast::<u8>(), sz, user_addr, used_raw);
            }
            prev_link = ptr::addr_of_mut!((*cur).next);
            cur = next_free;
        }

        let Some(worst_need) = eff_align.checked_add(payload_aligned) else {
            return ptr::null_mut();
        };
        let Some(total) = checked_align_up(worst_need, PAGE_SIZE) else {
            return ptr::null_mut();
        };
        if total == 0 || total > isize::MAX as usize {
            return ptr::null_mut();
        }
        let pages = total / PAGE_SIZE;
        let base = grow(pages);
        let base_addr = base as usize;
        if base.is_null() || (base_addr & (MIN_ALIGN - 1)) != 0 {
            return ptr::null_mut();
        }
        if base_addr.checked_add(total).is_none() {
            return ptr::null_mut();
        }
        let Some((user_addr, used_raw)) =
            place_in_block(base_addr, total, payload_aligned, eff_align)
        else {
            self.insert_free_block(base, total);
            return ptr::null_mut();
        };
        self.carve_block(base, total, user_addr, used_raw)
    }

    unsafe fn carve_block(
        &self,
        blk_base: *mut u8,
        blk_size: usize,
        user_addr: usize,
        used_raw: usize,
    ) -> *mut u8 {
        let blk_addr = blk_base as usize;
        let Some(meta_addr) = user_addr.checked_sub(HDR) else {
            self.insert_free_block(blk_base, blk_size);
            return ptr::null_mut();
        };
        let Some(front_slack) = meta_addr.checked_sub(blk_addr) else {
            self.insert_free_block(blk_base, blk_size);
            return ptr::null_mut();
        };

        let (alloc_base, rem_after_front, alloc_need) = if front_slack >= MIN_BLOCK {
            let Some(rem) = blk_size.checked_sub(front_slack) else {
                return ptr::null_mut();
            };
            let Some(need) = used_raw.checked_sub(front_slack) else {
                return ptr::null_mut();
            };
            let next_base = blk_base.add(front_slack);
            self.insert_free_block(blk_base, front_slack);
            (next_base, rem, need)
        } else {
            (blk_base, blk_size, used_raw)
        };

        let Some(tail_slack) = rem_after_front.checked_sub(alloc_need) else {
            return ptr::null_mut();
        };
        let alloc_final_size = if tail_slack >= MIN_BLOCK {
            let tail_base = alloc_base.add(alloc_need);
            self.insert_free_block(tail_base, tail_slack);
            alloc_need
        } else {
            rem_after_front
        };

        let Some(user_offset) = user_addr.checked_sub(alloc_base as usize) else {
            return ptr::null_mut();
        };
        let user_ptr = alloc_base.add(user_offset);
        let meta_ptr = user_ptr.sub(HDR).cast::<AllocMeta>();
        ptr::write(
            meta_ptr,
            AllocMeta {
                raw_base: alloc_base,
                raw_size: alloc_final_size,
            },
        );
        user_ptr
    }

    unsafe fn dealloc_ptr(&self, ptr: *mut u8) {
        if ptr.is_null() {
            return;
        }
        let meta_ptr = ptr.sub(HDR).cast::<AllocMeta>();
        let meta = ptr::read(meta_ptr);
        self.insert_free_block(meta.raw_base, meta.raw_size);
    }

    unsafe fn insert_free_block(&self, raw_base: *mut u8, raw_size: usize) {
        if raw_base.is_null() || raw_size < MIN_BLOCK {
            return;
        }
        let blk = raw_base.cast::<Block>();
        (*blk).size = raw_size;

        let head_ptr = self.free_head.get();
        let mut prev_link: *mut *mut Block = head_ptr;
        let mut prev_blk: *mut Block = ptr::null_mut();
        let mut cur: *mut Block = *head_ptr;

        while !cur.is_null() && (cur as usize) < (blk as usize) {
            prev_blk = cur;
            prev_link = ptr::addr_of_mut!((*cur).next);
            cur = (*cur).next;
        }

        (*blk).next = cur;

        if !cur.is_null() && (blk as usize).checked_add((*blk).size) == Some(cur as usize) {
            if let Some(merged) = (*blk).size.checked_add((*cur).size) {
                if merged <= isize::MAX as usize {
                    (*blk).size = merged;
                    (*blk).next = (*cur).next;
                }
            }
        }

        if !prev_blk.is_null()
            && (prev_blk as usize).checked_add((*prev_blk).size) == Some(blk as usize)
        {
            if let Some(merged) = (*prev_blk).size.checked_add((*blk).size) {
                if merged <= isize::MAX as usize {
                    (*prev_blk).size = merged;
                    (*prev_blk).next = (*blk).next;
                    return;
                }
            }
        }

        *prev_link = blk;
    }
}

#[cfg(target_arch = "wasm32")]
#[inline]
fn wasm_grow_pages(pages: usize) -> *mut u8 {
    if wasm32::memory_size(0) == 0 && wasm32::memory_grow(0, 1) == usize::MAX {
        return ptr::null_mut();
    }
    let old_pages = wasm32::memory_grow(0, pages);
    match checked_grow_region(old_pages, pages) {
        Some((base, _total)) => base as *mut u8,
        None => ptr::null_mut(),
    }
}

#[cfg(target_arch = "wasm32")]
unsafe impl GlobalAlloc for MiniAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.alloc_with_grow(layout.size(), layout.align(), wasm_grow_pages)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        self.dealloc_ptr(ptr);
    }
}

#[cfg(target_arch = "wasm32")]
static mut RESULT_BUF: Vec<u8> = Vec::new();

#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn wasm_version() -> u32 {
    1
}

#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn wasm_alloc(len: usize) -> *mut u8 {
    let sz = len.max(1);
    let Ok(layout) = Layout::from_size_align(sz, 16) else {
        return ptr::null_mut();
    };
    unsafe { heap_alloc(layout) }
}

#[cfg(target_arch = "wasm32")]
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

#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn wasm_result_ptr() -> *const u8 {
    unsafe { (*ptr::addr_of!(RESULT_BUF)).as_ptr() }
}

#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn wasm_result_len() -> u32 {
    unsafe { (*ptr::addr_of!(RESULT_BUF)).len() as u32 }
}

#[cfg(target_arch = "wasm32")]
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

#[cfg(target_arch = "wasm32")]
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

#[cfg(target_arch = "wasm32")]
unsafe fn store_result(json: alloc::string::String) -> u32 {
    let buf = &mut *ptr::addr_of_mut!(RESULT_BUF);
    *buf = json.into_bytes();
    buf.len() as u32
}

#[cfg(target_arch = "wasm32")]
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

#[cfg(target_arch = "wasm32")]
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

#[cfg(target_arch = "wasm32")]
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::alloc::{alloc as sys_alloc, dealloc as sys_dealloc, GlobalAlloc, Layout};

    struct FakePages {
        base: *mut u8,
        layout: Layout,
        cap_pages: usize,
        used_pages: usize,
    }

    impl FakePages {
        fn new(cap_pages: usize) -> Self {
            let layout = Layout::from_size_align(cap_pages * PAGE_SIZE, PAGE_SIZE).unwrap();
            let base = unsafe { sys_alloc(layout) };
            assert!(!base.is_null(), "host page arena allocation failed");
            Self {
                base,
                layout,
                cap_pages,
                used_pages: 0,
            }
        }

        fn grow(&mut self, pages: usize) -> *mut u8 {
            let Some(next) = self.used_pages.checked_add(pages) else {
                return ptr::null_mut();
            };
            if next > self.cap_pages {
                return ptr::null_mut();
            }
            let base_page = (self.base as usize) / PAGE_SIZE;
            if checked_grow_region(base_page + self.used_pages, pages).is_none() {
                return ptr::null_mut();
            }
            let out = unsafe { self.base.add(self.used_pages * PAGE_SIZE) };
            self.used_pages = next;
            out
        }
    }

    impl Drop for FakePages {
        fn drop(&mut self) {
            unsafe { sys_dealloc(self.base, self.layout) };
        }
    }

    struct TestGlobalAlloc {
        mini: MiniAlloc,
        pages: UnsafeCell<FakePages>,
    }

    impl TestGlobalAlloc {
        fn new(cap_pages: usize) -> Self {
            Self {
                mini: MiniAlloc::new(),
                pages: UnsafeCell::new(FakePages::new(cap_pages)),
            }
        }

        fn free_stats(&self) -> (usize, usize) {
            let mut count = 0usize;
            let mut bytes = 0usize;
            let mut prev_end = 0usize;
            unsafe {
                let mut cur = *self.mini.free_head.get();
                while !cur.is_null() {
                    let addr = cur as usize;
                    let sz = (*cur).size;
                    assert_eq!(addr % MIN_ALIGN, 0);
                    assert_eq!(sz % MIN_ALIGN, 0);
                    assert!(sz >= MIN_BLOCK);
                    assert!(addr > prev_end, "free list must stay strictly sorted and coalesced");
                    prev_end = addr + sz;
                    count += 1;
                    bytes += sz;
                    cur = (*cur).next;
                }
            }
            (count, bytes)
        }
    }

    unsafe impl GlobalAlloc for TestGlobalAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            self.mini
                .alloc_with_grow(layout.size(), layout.align(), |n| (*self.pages.get()).grow(n))
        }

        unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
            self.mini.dealloc_ptr(ptr);
        }
    }

    #[test]
    fn high_alignments_interleaved_non_overlapping_and_full_coalesce() {
        let ga = TestGlobalAlloc::new(32);
        let alignments = [
            1usize, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096, 8192, 16384, 32768,
            65536, 131072,
        ];
        let sizes = [0usize, 1, 7, 15, 16, 17, 33, 129, 1024, 4113];
        let mut live: Vec<(*mut u8, Layout, u8)> = Vec::new();

        for (i, &align) in alignments.iter().enumerate() {
            let size = sizes[i % sizes.len()];
            let tag = ((i * 37 + 19) & 0xFF) as u8;
            let layout = Layout::from_size_align(size.max(1), align).unwrap();
            let p = unsafe { ga.alloc(layout) };
            assert!(!p.is_null(), "alloc failed for size={size} align={align}");
            assert_eq!(
                (p as usize) % align,
                0,
                "returned pointer {p:p} is not {align}-byte aligned"
            );
            unsafe { ptr::write_bytes(p, tag, layout.size()) };
            live.push((p, layout, tag));
        }

        for i in 0..live.len() {
            let (pi, li, tag_i) = live[i];
            let start_i = pi as usize;
            let end_i = start_i + li.size();
            let slice = unsafe { core::slice::from_raw_parts(pi, li.size()) };
            assert!(slice.iter().all(|&b| b == tag_i));
            for (pj, lj, _) in live.iter().skip(i + 1) {
                let start_j = *pj as usize;
                let end_j = start_j + lj.size();
                assert!(
                    end_i <= start_j || end_j <= start_i,
                    "overlapping allocations [{start_i:#x}..{end_i:#x}) and [{start_j:#x}..{end_j:#x})"
                );
            }
        }

        let mut order: Vec<usize> = (0..live.len()).step_by(2).collect();
        order.extend((1..live.len()).step_by(2).rev());
        for idx in order {
            let (p, layout, tag) = live[idx];
            let slice = unsafe { core::slice::from_raw_parts(p, layout.size()) };
            assert!(slice.iter().all(|&b| b == tag));
            unsafe { ga.dealloc(p, layout) };
        }

        let grown_bytes = unsafe { (*ga.pages.get()).used_pages * PAGE_SIZE };
        let (blocks, free_bytes) = ga.free_stats();
        assert_eq!(blocks, 1, "all freed blocks must coalesce into 1 block");
        assert_eq!(free_bytes, grown_bytes, "every byte of front/tail slack must be recovered");

        let pages_before = unsafe { (*ga.pages.get()).used_pages };
        let reuse_layout = Layout::from_size_align(grown_bytes - 8192, 4096).unwrap();
        let reused = unsafe { ga.alloc(reuse_layout) };
        assert!(!reused.is_null());
        assert_eq!((reused as usize) % 4096, 0);
        assert_eq!(unsafe { (*ga.pages.get()).used_pages }, pages_before);
        unsafe { ga.dealloc(reused, reuse_layout) };
        assert_eq!(ga.free_stats(), (1, grown_bytes));
    }

    #[test]
    fn overflow_oom_and_invalid_inputs_return_null() {
        assert_eq!(checked_align_up(usize::MAX, 16), None);
        assert_eq!(checked_align_up(usize::MAX - 14, 16), None);
        assert_eq!(checked_align_up(usize::MAX - 15, 16), Some(usize::MAX - 15));
        assert_eq!(checked_align_up(16, 0), None);
        assert_eq!(checked_align_up(16, 3), None);
        let top_bit = 1usize << (usize::BITS - 1);
        assert_eq!(checked_align_up(1, top_bit), Some(top_bit));
        assert_eq!(checked_align_up(top_bit + 1, top_bit), None);

        assert_eq!(checked_grow_region(usize::MAX, 1), None);
        assert_eq!(checked_grow_region(0, 1), None);
        assert_eq!(checked_grow_region(1, 0), None);
        assert_eq!(checked_grow_region((usize::MAX / PAGE_SIZE) + 1, 1), None);
        assert_eq!(checked_grow_region(1, (usize::MAX / PAGE_SIZE) + 1), None);
        assert_eq!(checked_grow_region(usize::MAX / PAGE_SIZE, 2), None);
        assert_eq!(
            checked_grow_region(1, (isize::MAX as usize / PAGE_SIZE) + 1),
            None
        );

        let mini = MiniAlloc::new();
        let mut fake = FakePages::new(4);
        unsafe {
            assert!(mini.alloc_with_grow(usize::MAX, 16, |n| fake.grow(n)).is_null());
            assert!(mini
                .alloc_with_grow(usize::MAX - 15, 16, |n| fake.grow(n))
                .is_null());
            assert!(mini
                .alloc_with_grow(usize::MAX - 65535, 64, |n| fake.grow(n))
                .is_null());
            assert!(mini
                .alloc_with_grow(isize::MAX as usize, 16, |n| fake.grow(n))
                .is_null());
            assert!(mini
                .alloc_with_grow(isize::MAX as usize - 15, 16, |n| fake.grow(n))
                .is_null());
            assert!(mini.alloc_with_grow(64, top_bit, |n| fake.grow(n)).is_null());
            assert!(mini
                .alloc_with_grow(top_bit >> 1, top_bit >> 1, |n| fake.grow(n))
                .is_null());
            assert!(mini.alloc_with_grow(32, 0, |n| fake.grow(n)).is_null());
            assert!(mini.alloc_with_grow(32, 12, |n| fake.grow(n)).is_null());
            assert!(mini
                .alloc_with_grow(32, 16, |_pages| ptr::null_mut())
                .is_null());
            assert!(mini
                .alloc_with_grow(10 * PAGE_SIZE, 16, |n| fake.grow(n))
                .is_null());
            mini.dealloc_ptr(ptr::null_mut());
        }
        assert_eq!(fake.used_pages, 0);
    }

    #[test]
    fn global_alloc_zeroed_and_realloc_honor_high_alignment() {
        let ga = TestGlobalAlloc::new(8);
        let l1 = Layout::from_size_align(512, 4096).unwrap();
        unsafe {
            let dirty = ga.alloc(l1);
            assert!(!dirty.is_null());
            assert_eq!((dirty as usize) % 4096, 0);
            ptr::write_bytes(dirty, 0xAA, l1.size());
            ga.dealloc(dirty, l1);

            let zeroed = ga.alloc_zeroed(l1);
            assert!(!zeroed.is_null());
            assert_eq!((zeroed as usize) % 4096, 0);
            let zs = core::slice::from_raw_parts(zeroed, l1.size());
            assert!(zs.iter().all(|&b| b == 0));

            for (idx, b) in core::slice::from_raw_parts_mut(zeroed, l1.size())
                .iter_mut()
                .enumerate()
            {
                *b = (idx & 0xFF) as u8;
            }

            let grown = ga.realloc(zeroed, l1, 2048);
            assert!(!grown.is_null());
            assert_eq!((grown as usize) % 4096, 0);
            let gs = core::slice::from_raw_parts(grown, 512);
            for (idx, &b) in gs.iter().enumerate() {
                assert_eq!(b, (idx & 0xFF) as u8);
            }

            let l2 = Layout::from_size_align(2048, 4096).unwrap();
            let shrunk = ga.realloc(grown, l2, 128);
            assert!(!shrunk.is_null());
            assert_eq!((shrunk as usize) % 4096, 0);
            let ss = core::slice::from_raw_parts(shrunk, 128);
            for (idx, &b) in ss.iter().enumerate() {
                assert_eq!(b, (idx & 0xFF) as u8);
            }

            let l3 = Layout::from_size_align(128, 4096).unwrap();
            ga.dealloc(shrunk, l3);
        }

        let grown_bytes = unsafe { (*ga.pages.get()).used_pages * PAGE_SIZE };
        assert_eq!(ga.free_stats(), (1, grown_bytes));
    }
}
