//! The system allocator, asking for huge pages for large buffers.
//!
//! A page bitmap or a decoded image is many megabytes that are written
//! once; taken from the kernel 4 KB at a time, the page faults cost more
//! than the drawing.

use std::alloc::{GlobalAlloc, Layout, System};

pub struct Alloc;

const BIG: usize = 4 << 20;

#[cfg(target_os = "linux")]
fn advise(p: *mut u8, size: usize) {
    use std::ffi::{c_int, c_void};
    extern "C" {
        fn madvise(addr: *mut c_void, len: usize, advice: c_int) -> c_int;
    }
    const HUGE: usize = 2 << 20;
    const MADV_HUGEPAGE: c_int = 14;
    // Only whole huge pages inside the buffer.
    let start = (p as usize).next_multiple_of(HUGE);
    let end = (p as usize + size) / HUGE * HUGE;
    if !p.is_null() && start < end {
        // SAFETY: the range is inside an allocation; the advice changes
        // how it is backed, not its contents. Failure does not matter.
        unsafe { madvise(start as *mut c_void, end - start, MADV_HUGEPAGE) };
    }
}

#[cfg(not(target_os = "linux"))]
fn advise(_: *mut u8, _: usize) {}

// SAFETY: every call goes to the system allocator unchanged.
unsafe impl GlobalAlloc for Alloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = System.alloc(l);
        if l.size() >= BIG {
            advise(p, l.size());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = System.alloc_zeroed(l);
        if l.size() >= BIG {
            advise(p, l.size());
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        System.realloc(p, l, size)
    }
}
