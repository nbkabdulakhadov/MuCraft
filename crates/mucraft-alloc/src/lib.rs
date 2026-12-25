//! The system allocator, asking for huge pages for large buffers.
//!
//! A page bitmap or a decoded image is many megabytes that are written
//! once; taken from the kernel 4 KB at a time, the page faults cost more
//! than the drawing.
//!
//! On Linux [`pool`] stands before it: that of musl is slow and has one lock
//! for all threads, that of glibc keeps a heap for each thread, and those of
//! a server under load grow to gigabytes. What a large document needed goes
//! back to the kernel when it is closed.

use std::alloc::{GlobalAlloc, Layout};

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
use pool::Pool as Base;
#[cfg(not(all(target_os = "linux", target_pointer_width = "64")))]
use std::alloc::System as Base;

pub struct Alloc;

/// The smallest buffer that huge pages are for.
#[cfg(target_os = "linux")]
const BIG: usize = 4 << 20;
/// The smallest one that [`advise`] looks after.
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
const FROM: usize = pool::LARGE + 1;
#[cfg(all(target_os = "linux", not(target_pointer_width = "64")))]
const FROM: usize = BIG;

/// Advises huge pages for a buffer that is not one of the pool.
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
    if size >= FROM && !p.is_null() && start < end {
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
        advise(p, l.size());
        p
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = Base.alloc_zeroed(l);
        advise(p, l.size());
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
///
/// Small blocks are cut from spans, one class in each. A span that has all its
/// blocks back can be cut for another class; when there are many such, the
/// kernel gets their memory. Large blocks are mappings of their own.
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
mod pool {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::{Cell, UnsafeCell};
    use std::ffi::{c_int, c_void};
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};

    /// The largest block of the shards.
    const SMALL: usize = 32 << 10;
    /// The largest one that is kept.
    pub const LARGE: usize = 32 << 20;
    /// So many bytes of large blocks are kept, and as many of empty spans; or
    /// more, up to half of what is in use, for that soon needs them again.
    const KEPT: usize = 16 << 20;
    /// What small blocks are cut from, and what the kernel is asked for: the
    /// first span of a region has the [`Span`]s of the others.
    const SPAN: usize = 128 << 10;
    const REGION: usize = 4 << 20;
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

    /// A block that nobody uses: the next one in its list.
    struct Free {
        next: *mut Free,
    }

    /// What is known of a span.
    struct Span {
        /// Its neighbours among the spans of its class that have free blocks;
        /// an empty one only has the next one.
        next: *mut Span,
        prev: *mut Span,
        free: *mut Free,
        /// How many blocks were cut from it, from its start on.
        cut: usize,
        /// How many of these are somewhere else: in shards, or in use.
        out: usize,
    }

    impl Span {
        /// The span that a small block is in.
        ///
        /// # Safety
        /// `p` was cut from a span.
        unsafe fn of(p: *mut Free) -> *mut Span {
            let at = p as usize % REGION;
            p.cast::<u8>().sub(at).cast::<Span>().add(at / SPAN)
        }

        /// Where the memory of a span starts.
        ///
        /// # Safety
        /// `s` is one of the spans at the start of a region.
        unsafe fn start(s: *mut Span) -> *mut u8 {
            let at = s as usize % REGION;
            s.cast::<u8>().sub(at).add(at / size_of::<Span>() * SPAN)
        }
    }

    /// The spans of a class that have free blocks.
    struct Spans(*mut Span);

    impl Spans {
        /// # Safety
        /// `s` is in no list.
        unsafe fn link(&mut self, s: *mut Span) {
            (*s).prev = null_mut();
            (*s).next = self.0;
            if !self.0.is_null() {
                (*self.0).prev = s;
            }
            self.0 = s;
        }

        /// # Safety
        /// `s` is in this list.
        unsafe fn unlink(&mut self, s: *mut Span) {
            let (prev, next) = ((*s).prev, (*s).next);
            if prev.is_null() {
                self.0 = next;
            } else {
                (*prev).next = next;
            }
            if !next.is_null() {
                (*next).prev = prev;
            }
        }
    }

    /// Spans that no block is out of: those that still have their memory, how
    /// many these are, and those that gave it to the kernel; and how many
    /// others there are.
    struct Empty {
        kept: *mut Span,
        count: usize,
        bare: *mut Span,
        used: usize,
    }

    const NO_SPANS: Empty = Empty { kept: null_mut(), count: 0, bare: null_mut(), used: 0 };

    /// Large blocks that are kept, how many bytes these are, and how many are
    /// in use.
    struct Big {
        lists: [List; CLASSES],
        kept: usize,
        used: usize,
    }

    const NO_BLOCKS: Big = Big { lists: [NONE; CLASSES], kept: 0, used: 0 };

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
    static SPANS: [Lock<Spans>; SMALLS] = [const { Lock::new(Spans(null_mut())) }; SMALLS];
    static EMPTY: Lock<Empty> = Lock::new(NO_SPANS);
    static BIG: Lock<Big> = Lock::new(NO_BLOCKS);

    /// How many threads have a shard.
    static THREADS: [AtomicUsize; SHARDS] = [const { AtomicUsize::new(0) }; SHARDS];

    /// The shard of this thread: one that no other has, if there is any. What
    /// is in it is used by the next thread when this one ends.
    fn shard() -> &'static Lock<Shard> {
        struct Leave(usize);
        impl Drop for Leave {
            fn drop(&mut self) {
                rest(self.0);
                THREADS[self.0].fetch_sub(1, Relaxed);
            }
        }
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        thread_local! {
            static MINE: Cell<usize> = const { Cell::new(usize::MAX) };
            static END: Cell<Option<Leave>> = const { Cell::new(None) };
        }
        let mut n = MINE.get();
        if n == usize::MAX {
            n = THREADS.iter().position(|t| t.compare_exchange(0, 1, Relaxed, Relaxed).is_ok()).unwrap_or_else(|| {
                let n = NEXT.fetch_add(1, Relaxed) % SHARDS;
                THREADS[n].fetch_add(1, Relaxed);
                n
            });
            // This comes first, for the other may allocate.
            MINE.set(n);
            if END.try_with(|e| e.set(Some(Leave(n)))).is_err() {
                THREADS[n].fetch_sub(1, Relaxed);
            }
        }
        &OWN[n]
    }

    extern "C" {
        fn mmap(addr: *mut c_void, len: usize, prot: c_int, flags: c_int, fd: c_int, offset: i64) -> *mut c_void;
        fn mremap(addr: *mut c_void, len: usize, new: usize, flags: c_int, ...) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> c_int;
        fn madvise(addr: *mut c_void, len: usize, advice: c_int) -> c_int;
    }
    const MADV_DONTNEED: c_int = 4;
    const MADV_HUGEPAGE: c_int = 14;
    const MREMAP_MAYMOVE: c_int = 1;

    /// What mmap and mremap answer, with null when there is no memory.
    fn mapped(p: *mut c_void) -> *mut u8 {
        if p as isize == -1 { null_mut() } else { p.cast() }
    }

    /// Memory of the kernel, all zeros.
    fn map(len: usize) -> *mut u8 {
        const READ_WRITE: c_int = 1 | 2;
        const PRIVATE_ANONYMOUS: c_int = 2 | 0x20;
        // SAFETY: a new mapping, wherever there is room.
        mapped(unsafe { mmap(null_mut(), len, READ_WRITE, PRIVATE_ANONYMOUS, -1, 0) })
    }

    /// Memory for a large block of a class.
    fn large(class: usize) -> *mut u8 {
        let p = map(room(class));
        if room(class) >= super::BIG && !p.is_null() {
            // SAFETY: this changes how the mapping is backed, and nothing when
            // it fails. It is for all of it: mremap only takes what is one.
            unsafe { madvise(p.cast(), room(class), MADV_HUGEPAGE) };
        }
        p
    }

    /// Asks the kernel for a region; its spans are the bare ones now.
    ///
    /// # Safety
    /// There are none.
    unsafe fn region(e: &mut Empty) {
        let p = map(2 * REGION);
        if p.is_null() {
            return;
        }
        let before = p.align_offset(REGION);
        let spans = p.add(before).cast::<Span>();
        if before > 0 {
            munmap(p.cast(), before);
        }
        munmap(p.add(before + REGION).cast(), REGION - before);
        for i in (1..REGION / SPAN).rev() {
            let s = spans.add(i);
            (*s).next = e.bare;
            e.bare = s;
        }
    }

    /// Fills a list with a batch of blocks.
    ///
    /// # Safety
    /// `list` is the empty one of that class.
    unsafe fn refill(list: &mut List, class: usize) {
        on_fork();
        let (n, size) = (batch(class), room(class));
        let mut last: *mut *mut Free = &mut list.head;
        SPANS[class].with(|spans| {
            while list.count < n {
                if spans.0.is_null() {
                    let s = EMPTY.with(|e| {
                        e.used += 1;
                        if !e.kept.is_null() {
                            let s = e.kept;
                            e.kept = (*s).next;
                            e.count -= 1;
                            return s;
                        }
                        if e.bare.is_null() {
                            region(e);
                        }
                        let s = e.bare;
                        if !s.is_null() {
                            e.bare = (*s).next;
                        }
                        s
                    });
                    if s.is_null() {
                        break;
                    }
                    ((*s).free, (*s).cut, (*s).out) = (null_mut(), 0, 0);
                    spans.link(s);
                }
                let s = spans.0;
                let start = Span::start(s);
                while list.count < n {
                    let p = if !(*s).free.is_null() {
                        let p = (*s).free;
                        (*s).free = (*p).next;
                        p
                    } else if (*s).cut < SPAN / size {
                        (*s).cut += 1;
                        start.add(((*s).cut - 1) * size).cast()
                    } else {
                        break;
                    };
                    (*s).out += 1;
                    *last = p;
                    last = &raw mut (*p).next;
                    list.count += 1;
                }
                if (*s).free.is_null() && (*s).cut == SPAN / size {
                    spans.unlink(s);
                }
            }
        });
        *last = null_mut();
    }

    /// Gives blocks back to their spans.
    ///
    /// # Safety
    /// `p` is a list of blocks of that class.
    unsafe fn give(mut p: *mut Free, class: usize) {
        let all = SPAN / room(class);
        let mut empty: *mut Span = null_mut();
        SPANS[class].with(|spans| {
            while !p.is_null() {
                let next = (*p).next;
                let s = Span::of(p);
                if (*s).free.is_null() && (*s).cut == all {
                    spans.link(s);
                }
                (*p).next = (*s).free;
                (*s).free = p;
                (*s).out -= 1;
                if (*s).out == 0 {
                    spans.unlink(s);
                    (*s).next = empty;
                    empty = s;
                }
                p = next;
            }
        });
        while !empty.is_null() {
            let s = empty;
            empty = (*s).next;
            let mut over = EMPTY.with(|e| {
                (*s).next = e.kept;
                e.kept = s;
                e.count += 1;
                e.used = e.used.saturating_sub(1);
                let mut over = null_mut();
                while e.count > (KEPT / SPAN).max(e.used / 2) {
                    let s = e.kept;
                    e.kept = (*s).next;
                    e.count -= 1;
                    (*s).next = over;
                    over = s;
                }
                over
            });
            while !over.is_null() {
                let s = over;
                over = (*s).next;
                madvise(Span::start(s).cast(), SPAN, MADV_DONTNEED);
                EMPTY.with(|e| {
                    (*s).next = e.bare;
                    e.bare = s;
                });
            }
        }
    }

    /// Gives back what is in a shard when a large document has just been
    /// closed: each block that is kept here keeps a span.
    fn rest(shard: usize) {
        if EMPTY.with(|e| e.count) < KEPT / SPAN {
            return;
        }
        for class in 0..SMALLS {
            let list = OWN[shard].with(|s| std::mem::replace(&mut s[class], NONE));
            // SAFETY: these blocks are in no other list now.
            unsafe { give(list.head, class) };
        }
    }

    /// Has the locks looked after in processes that a fork makes.
    fn on_fork() {
        type Handler = Option<unsafe extern "C" fn()>;
        extern "C" {
            fn pthread_atfork(before: Handler, parent: Handler, child: Handler) -> c_int;
        }
        unsafe extern "C" fn child() {
            OWN.iter().for_each(|l| l.reset([NONE; SMALLS]));
            SPANS.iter().for_each(|l| l.reset(Spans(null_mut())));
            EMPTY.reset(NO_SPANS);
            BIG.reset(NO_BLOCKS);
        }
        static DONE: AtomicBool = AtomicBool::new(false);
        if !DONE.swap(true, Relaxed) {
            // SAFETY: the handler only touches what is above.
            unsafe { pthread_atfork(None, None, Some(child)) };
        }
    }

    /// A large block that was kept, or null. Either way there is one more in
    /// use.
    unsafe fn kept(class: usize) -> *mut u8 {
        BIG.with(|b| {
            b.used += room(class);
            let p = b.lists[class].pop();
            if !p.is_null() {
                b.kept -= room(class);
            }
            p
        })
    }

    /// Keeps a large block, and gives the kernel what is too much then.
    ///
    /// # Safety
    /// Nobody uses it, and it is of that class.
    unsafe fn keep(p: *mut u8, class: usize) {
        let over = |b: &mut Big| {
            if b.kept <= KEPT.max(b.used / 4) {
                return None;
            }
            let c = (SMALLS..CLASSES).rev().find(|c| b.lists[*c].count > 0)?;
            b.kept -= room(c);
            Some((b.lists[c].pop(), c))
        };
        let mut next = BIG.with(|b| {
            b.used = b.used.saturating_sub(room(class));
            b.lists[class].push(p);
            b.kept += room(class);
            over(b)
        });
        while let Some((p, c)) = next {
            munmap(p.cast(), room(c));
            next = BIG.with(over);
        }
    }

    pub struct Pool;

    impl Pool {
        fn has(l: &Layout, size: usize) -> bool {
            l.align() <= ALIGN && size <= LARGE
        }
    }

    // SAFETY: a block of a class has at least the bytes that were asked for
    // and is a multiple of 16 bytes from the start of a span, or a mapping. It
    // is in one list, or with one owner.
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
                p if p.is_null() => large(c),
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
                return large(c);
            }
            p
        }

        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            if !Pool::has(&l, l.size()) {
                return System.dealloc(p, l);
            }
            let c = class(l.size());
            if c >= SMALLS {
                keep(p, c);
                return;
            }
            let many = shard().with(|s| {
                let (list, n) = (&mut s[c], batch(c));
                list.push(p);
                if list.count < 2 * n {
                    return null_mut();
                }
                // One batch stays.
                let first = list.head;
                let last = (1..n).fold(first, |p, _| (*p).next);
                list.head = (*last).next;
                list.count -= n;
                (*last).next = null_mut();
                first
            });
            if !many.is_null() {
                give(many, c);
            }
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
                        // One that was kept is there already; the kernel does
                        // not have to copy.
                        let mut to = kept(b);
                        if to.is_null() {
                            to = mapped(mremap(p.cast(), room(a), room(b), MREMAP_MAYMOVE));
                            if !to.is_null() {
                                BIG.with(|b| b.used = b.used.saturating_sub(room(a)));
                                return to;
                            }
                            to = large(b);
                            if to.is_null() {
                                return to;
                            }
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

        /// Much memory goes back to the kernel, and can be had again.
        #[test]
        fn what_a_large_document_needed_is_given_back() {
            const MANY: usize = 300 << 20;
            let resident = || {
                let all = std::fs::read_to_string("/proc/self/statm").unwrap();
                all.split(' ').nth(1).unwrap().parse::<usize>().unwrap() * 4096
            };
            for size in [100, 3000, 60_000, 1_500_000] {
                let l = Layout::from_size_align(size, 8).unwrap();
                for _ in 0..2 {
                    let before = resident();
                    let all: Vec<*mut u8> = (0..MANY / size)
                        .map(|i| unsafe {
                            let p = Pool.alloc_zeroed(l);
                            assert!(!p.is_null() && *p == 0 && *p.add(size - 1) == 0);
                            p.write_bytes(i as u8 | 1, size);
                            p
                        })
                        .collect();
                    let most = resident();
                    assert!(most > before + MANY / 2, "{size}: {before} {most}");
                    for (i, p) in all.iter().enumerate() {
                        unsafe {
                            assert!(**p == i as u8 | 1 && *p.add(size - 1) == i as u8 | 1);
                            Pool.dealloc(*p, l);
                        }
                    }
                    let left = resident();
                    assert!(left < most - MANY / 2, "{size}: {before} {most} {left}");
                }
            }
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
