//! Work that is ended from outside: opening a document has no result to give
//! up half-way, so it unwinds, as it does after a mistake.

use std::cell::{Cell, RefCell};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;

/// Is set, by any thread, to end the work that watches it.
pub type Flag = Arc<AtomicBool>;

/// What such work ends with.
#[derive(Debug)]
pub struct Stopped;

thread_local! {
    static FLAG: RefCell<Option<Flag>> = const { RefCell::new(None) };
    static NEXT: Cell<u32> = const { Cell::new(0) };
}

/// The flag that this thread watches.
pub fn flag() -> Option<Flag> {
    FLAG.with_borrow(|f| f.clone())
}

/// Runs `f`, on another thread than the flag is from, say.
pub fn with<R>(flag: Option<Flag>, f: impl FnOnce() -> R) -> R {
    struct Back(Option<Flag>);
    impl Drop for Back {
        fn drop(&mut self) {
            FLAG.set(self.0.take());
        }
    }
    let _back = Back(FLAG.replace(flag));
    f()
}

/// Runs `f` until it ends or the flag is set.
pub fn watched<R>(flag: &Flag, f: impl FnOnce() -> R) -> Result<R, Stopped> {
    let r = catch_unwind(AssertUnwindSafe(|| with(Some(flag.clone()), f)));
    match r {
        _ if flag.load(Relaxed) => Err(Stopped),
        Ok(r) => Ok(r),
        Err(e) => resume_unwind(e),
    }
}

/// Ends the work when its flag is set. For places that all long work comes
/// by, where no lock is held.
pub fn check() {
    // Most calls only count.
    let n = NEXT.get();
    NEXT.set(n.wrapping_add(1));
    if n % 64 == 0 {
        now();
    }
}

/// The same for places that are come by seldom.
pub fn now() {
    if FLAG.with_borrow(|f| f.as_ref().is_some_and(|f| f.load(Relaxed))) {
        resume_unwind(Box::new(Stopped));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn work_ends_when_it_is_told_to() {
        let flag = Flag::default();
        assert_eq!(watched(&flag, || 7).unwrap(), 7);
        let ended = std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(20));
                flag.store(true, Relaxed);
            });
            // Also on a thread that the work has started.
            watched(&flag, || {
                let f = super::flag();
                std::thread::scope(|s| s.spawn(|| with(f, || loop { check() })).join().unwrap_or_else(|e| resume_unwind(e)))
            })
        });
        assert!(ended.is_err() && super::flag().is_none());
        check();
    }
}
