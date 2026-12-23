//! The system allocator, asking for huge pages for large buffers.
//!
//! A page bitmap or a decoded image is many megabytes that are written
//! once; taken from the kernel 4 KB at a time, the page faults cost more
//! than the drawing.
//!
//! On Linux [`pool`] stands before it: that of musl is slow and has one lock
//! for all threads, that of glibc keeps a heap for each thread, and those of
//! a server under load grow to gigabytes.

use std::alloc::{GlobalAlloc, Layout};

#[cfg(target_os = "linux")]
use pool::Pool as Base;
#[cfg(not(target_os = "linux"))]
use std::alloc::System as Base;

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

// SAFETY: every call goes to an allocator unchanged.
unsafe impl GlobalAlloc for Alloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = Base.alloc(l);
        if l.size() >= BIG {
            advise(p, l.size());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = Base.alloc_zeroed(l);
        if l.size() >= BIG {
            advise(p, l.size());
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        Base.dealloc(p, l)
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        Base.realloc(p, l, size)
    }
}

/// Blocks that are kept after use. There are classes of sizes; small ones have
/// lists in shards that threads share as little as possible, large ones a list
/// for all. The size of a block says where it comes from, so nothing is
/// written beside it.
#[cfg(any(target_os = "linux", test))]
mod pool {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::{Cell, UnsafeCell};
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};

    /// The largest block of the shards.
    const SMALL: usize = 32 << 10;
    /// The largest one that is kept.
    const LARGE: usize = 32 << 20;
    /// Large blocks are kept up to so many bytes together.
    const KEPT: usize = 64 << 20;
    const SHARDS: usize = 64;
    const ALIGN: usize = 16;

    /// The class of a size: steps of 16 bytes up to 1 KB, then four for each
    /// doubling.
    const fn class(size: usize) -> usize {
        if size <= 16 {
            0
        } else if size <= 1024 {
            (size - 1) / 16
        } else {
            let b = (size - 1).ilog2() as usize;
            64 + (b - 10) * 4 + (((size - 1) >> (b - 2)) & 3)
        }
    }

    /// The bytes that blocks of a class have.
    const fn room(class: usize) -> usize {
        if class < 64 {
            (class + 1) * 16
        } else {
            (5 + class % 4) << (class / 4 - 16 + 8)
        }
    }

    /// How many blocks of a class are made, and go from shard to shard, at
    /// once.
    const fn batch(class: usize) -> usize {
        match SMALL / room(class) {
            0 | 1 => 2,
            n if n > 256 => 256,
            n => n,
        }
    }

    const SMALLS: usize = class(SMALL) + 1;
    const CLASSES: usize = class(LARGE) + 1;

    /// A block that nobody uses: the next one in its list and, of the first in
    /// a batch, the next batch.
    struct Free {
        next: *mut Free,
        batch: *mut Free,
    }

    #[derive(Clone, Copy)]
    struct List {
        head: *mut Free,
        count: usize,
    }

    const NONE: List = List { head: null_mut(), count: 0 };

    impl List {
        /// # Safety
        /// `p` is a block that nobody uses, large enough for a [`Free`].
        unsafe fn push(&mut self, p: *mut u8) {
            let p = p.cast::<Free>();
            (*p).next = self.head;
            self.head = p;
            self.count += 1;
        }

        /// # Safety
        /// The list is one of such blocks.
        unsafe fn pop(&mut self) -> *mut u8 {
            let p = self.head;
            if !p.is_null() {
                self.head = (*p).next;
                self.count -= 1;
            }
            p.cast()
        }
    }

    /// A lock that takes no memory; it is held for a few instructions.
    #[repr(align(128))]
    struct Lock<T> {
        held: AtomicBool,
        value: UnsafeCell<T>,
    }

    // SAFETY: the value is only reached by who holds the lock.
    unsafe impl<T> Sync for Lock<T> {}

    impl<T> Lock<T> {
        const fn new(value: T) -> Lock<T> {
            Lock { held: AtomicBool::new(false), value: UnsafeCell::new(value) }
        }

        fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
            let mut tries = 0;
            while self.held.swap(true, Acquire) {
                while self.held.load(Relaxed) {
                    tries += 1;
                    if tries % 128 == 0 { std::thread::yield_now() } else { std::hint::spin_loop() }
                }
            }
            // SAFETY: nobody else holds the lock.
            let r = f(unsafe { &mut *self.value.get() });
            self.held.store(false, Release);
            r
        }

        /// After a fork, when a thread that is not there any more holds it.
        fn reset(&self, value: T) {
            if self.held.load(Relaxed) {
                // SAFETY: there is no other thread. What was in it is lost.
                unsafe { self.value.get().write(value) };
                self.held.store(false, Release);
            }
        }
    }

    type Shard = [List; SMALLS];
    static OWN: [Lock<Shard>; SHARDS] = [const { Lock::new([NONE; SMALLS]) }; SHARDS];
    /// Batches of small blocks that some shard had too many of.
    static SPARE: [Lock<*mut Free>; SMALLS] = [const { Lock::new(null_mut()) }; SMALLS];
    /// Large blocks, and how many bytes they are.
    static BIG: Lock<([List; CLASSES], usize)> = Lock::new(([NONE; CLASSES], 0));

    fn shard() -> &'static Lock<Shard> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        thread_local!(static MINE: Cell<usize> = const { Cell::new(usize::MAX) });
        MINE.with(|m| {
            if m.get() == usize::MAX {
                m.set(NEXT.fetch_add(1, Relaxed) % SHARDS);
            }
            &OWN[m.get()]
        })
    }

    /// Gives a list a batch: a spare one, or a new one.
    ///
    /// # Safety
    /// `list` is the empty one of that class.
    unsafe fn refill(list: &mut List, class: usize) {
        let n = batch(class);
        list.head = SPARE[class].with(|s| {
            let b = *s;
            if !b.is_null() {
                *s = (*b).batch;
            }
            b
        });
        if !list.head.is_null() {
            list.count = n;
            return;
        }
        on_fork();
        let size = room(class);
        let p = System.alloc(Layout::from_size_align_unchecked(n * size, ALIGN));
        if !p.is_null() {
            (0..n).rev().for_each(|i| list.push(p.add(i * size)));
        }
    }

    /// Has the locks looked after in processes that a fork makes.
    fn on_fork() {
        type Handler = Option<unsafe extern "C" fn()>;
        extern "C" {
            fn pthread_atfork(before: Handler, parent: Handler, child: Handler) -> std::ffi::c_int;
        }
        unsafe extern "C" fn child() {
            OWN.iter().for_each(|l| l.reset([NONE; SMALLS]));
            SPARE.iter().for_each(|l| l.reset(null_mut()));
            BIG.reset(([NONE; CLASSES], 0));
        }
        static DONE: AtomicBool = AtomicBool::new(false);
        if !DONE.swap(true, Relaxed) {
            // SAFETY: the handler only touches what is above.
            unsafe { pthread_atfork(None, None, Some(child)) };
        }
    }

    /// The layout that a large block has at the system.
    fn whole(class: usize) -> Layout {
        // SAFETY: the alignment is a power of two and the size small.
        unsafe { Layout::from_size_align_unchecked(room(class), ALIGN) }
    }

    /// A large block that was kept, or null.
    unsafe fn kept(class: usize) -> *mut u8 {
        BIG.with(|(lists, total)| {
            let p = lists[class].pop();
            if !p.is_null() {
                *total -= room(class);
            }
            p
        })
    }

    pub struct Pool;

    impl Pool {
        fn has(l: &Layout, size: usize) -> bool {
            l.align() <= ALIGN && size <= LARGE
        }
    }

    // SAFETY: a block of a class has at least the bytes that were asked for
    // and is a multiple of 16 bytes from the start of memory of the system
    // that is aligned to as many. It is in one list, or with one owner.
    unsafe impl GlobalAlloc for Pool {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            if !Pool::has(&l, l.size()) {
                return System.alloc(l);
            }
            let c = class(l.size());
            if c < SMALLS {
                return shard().with(|s| {
                    if s[c].head.is_null() {
                        refill(&mut s[c], c);
                    }
                    s[c].pop()
                });
            }
            match kept(c) {
                p if p.is_null() => System.alloc(whole(c)),
                p => p,
            }
        }

        unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
            if !Pool::has(&l, l.size()) {
                return System.alloc_zeroed(l);
            }
            let c = class(l.size());
            let p = if c < SMALLS { self.alloc(l) } else { kept(c) };
            if !p.is_null() {
                p.write_bytes(0, l.size());
            } else if c >= SMALLS {
                return System.alloc_zeroed(whole(c));
            }
            p
        }

        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            if !Pool::has(&l, l.size()) {
                return System.dealloc(p, l);
            }
            let c = class(l.size());
            if c >= SMALLS {
                let keeps = BIG.with(|(lists, total)| {
                    let keeps = *total + room(c) <= KEPT;
                    if keeps {
                        lists[c].push(p);
                        *total += room(c);
                    }
                    keeps
                });
                if !keeps {
                    System.dealloc(p, whole(c));
                }
                return;
            }
            shard().with(|s| {
                let (list, n) = (&mut s[c], batch(c));
                list.push(p);
                if list.count >= 2 * n {
                    // One batch stays.
                    let first = list.head;
                    let last = (1..n).fold(first, |p, _| (*p).next);
                    list.head = (*last).next;
                    list.count -= n;
                    (*last).next = null_mut();
                    SPARE[c].with(|s| {
                        (*first).batch = *s;
                        *s = first;
                    });
                }
            })
        }

        unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
            let new = Layout::from_size_align_unchecked(size, l.align());
            match (Pool::has(&l, l.size()), Pool::has(&l, size)) {
                (false, false) => return System.realloc(p, l, size),
                (true, true) => {
                    let (a, b) = (class(l.size()), class(size));
                    if a == b {
                        return p;
                    }
                    if a >= SMALLS && b >= SMALLS {
                        // One that was kept is there already; the system may
                        // not have to copy.
                        let to = kept(b);
                        if to.is_null() {
                            return System.realloc(p, whole(a), room(b));
                        }
                        to.copy_from_nonoverlapping(p, l.size().min(size));
                        self.dealloc(p, l);
                        return to;
                    }
                }
                _ => {}
            }
            let to = self.alloc(new);
            if !to.is_null() {
                to.copy_from_nonoverlapping(p, l.size().min(size));
                self.dealloc(p, l);
            }
            to
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::mpsc;

        #[test]
        fn classes() {
            for size in (1..5000).chain((5000..LARGE).step_by(4093)).chain([SMALL, SMALL + 1, LARGE]) {
                let c = class(size);
                assert!(room(c) >= size && room(c) % ALIGN == 0 && c < CLASSES, "{size}");
                assert!(c == 0 || room(c - 1) < size, "{size}");
                assert!(size < 64 || room(c) <= size + size / 4 + 1, "{size}");
            }
            assert_eq!((class(SMALL) + 1, room(SMALLS - 1), room(CLASSES - 1)), (SMALLS, SMALL, LARGE));
        }

        /// Blocks of all sizes that go from thread to thread, grow and shrink,
        /// and keep what was written.
        #[test]
        fn blocks_are_nobody_elses() {
            struct Block(*mut u8, Layout, u8);
            unsafe impl Send for Block {}
            fn check(b: &Block) {
                let all = unsafe { std::slice::from_raw_parts(b.0, b.1.size()) };
                assert!(all.iter().all(|v| *v == b.2), "{:?}", b.1);
            }
            let (txs, rxs): (Vec<_>, Vec<_>) = (0..6).map(|_| mpsc::channel::<Block>()).unzip();
            std::thread::scope(|s| {
                for (t, rx) in rxs.into_iter().enumerate() {
                    let txs = txs.clone();
                    s.spawn(move || unsafe {
                        let mut seed = t as u64 * 7919 + 1;
                        let mut random = |n: usize| {
                            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                            (seed >> 33) as usize % n
                        };
                        let mut mine: Vec<Block> = Vec::new();
                        for i in 0..20_000 {
                            let top = [64, 600, 5000, 70_000, 700_000][[0, 0, 0, 1, 1, 1, 1, 2, 2, 3][random(10)] + (random(200) == 0) as usize];
                            let l = Layout::from_size_align(1 + random(top), [1, 8, 16, 64][random(4)]).unwrap();
                            let tag = i as u8;
                            let zeroed = random(4) == 0;
                            let p = if zeroed { Pool.alloc_zeroed(l) } else { Pool.alloc(l) };
                            assert!(!p.is_null() && p as usize % l.align() == 0);
                            if zeroed {
                                check(&Block(p, l, 0));
                            }
                            p.write_bytes(tag, l.size());
                            mine.push(Block(p, l, tag));
                            mine.extend(rx.try_iter());
                            while mine.len() > 60 {
                                let mut b = mine.swap_remove(random(60));
                                check(&b);
                                match random(3) {
                                    0 => txs[random(6)].send(b).unwrap_or_else(|e| Pool.dealloc(e.0 .0, e.0 .1)),
                                    1 => {
                                        let size = 1 + random(2 * b.1.size() + 40);
                                        let p = Pool.realloc(b.0, b.1, size);
                                        let l = Layout::from_size_align(size, b.1.align()).unwrap();
                                        check(&Block(p, Layout::from_size_align(size.min(b.1.size()), 1).unwrap(), b.2));
                                        p.write_bytes(b.2, size);
                                        b = Block(p, l, b.2);
                                        mine.push(b);
                                        if mine.len() < 70 {
                                            break;
                                        }
                                    }
                                    _ => Pool.dealloc(b.0, b.1),
                                }
                            }
                        }
                        mine.iter().for_each(|b| {
                            check(b);
                            Pool.dealloc(b.0, b.1)
                        });
                    });
                }
            });
        }
    }
}
