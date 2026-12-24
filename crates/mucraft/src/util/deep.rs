//! Recursion that ends with an error before the stack does.

use std::cell::Cell;
use std::sync::Mutex;

thread_local! {
    /// Where the stack was when the outermost [`Deep`] of this thread began.
    static FROM: Cell<usize> = const { Cell::new(0) };
}

/// The most bytes of stack that recursion may take: the first thread of a
/// program mostly has 8 MB.
const MOST: usize = 6 << 20;

/// The stack of threads for recursion.
const STACK: usize = 16 << 20;

#[inline(never)]
fn here() -> usize {
    let x = 0u8;
    std::hint::black_box(&x as *const u8 as usize)
}

/// While it lives, [`too_deep`] counts from where it began.
pub struct Deep(bool);

impl Deep {
    pub fn begin() -> Deep {
        let first = FROM.get() == 0;
        if first {
            FROM.set(here());
        }
        Deep(first)
    }
}

impl Drop for Deep {
    fn drop(&mut self) {
        if self.0 {
            FROM.set(0);
        }
    }
}

/// Whether the stack is as good as used up.
pub fn too_deep() -> bool {
    let from = FROM.get();
    from != 0 && from.abs_diff(here()) > MOST
}

/// Runs `f` on a thread that has room for recursion, however little this
/// one has.
pub fn apart<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    let f = Mutex::new(Some(f));
    let flag = super::stop::flag();
    let run = || super::stop::with(flag.clone(), || f.lock().unwrap_or_else(|e| e.into_inner()).take().map(|f| f()));
    let made = std::thread::scope(|s| match std::thread::Builder::new().stack_size(STACK).spawn_scoped(s, run) {
        Ok(t) => t.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
        // There are too many threads.
        Err(_) => None,
    });
    made.or_else(run).expect("it runs here or there")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recursion_ends() {
        fn down(n: u32) -> u32 {
            let room = std::hint::black_box([n; 64]);
            if too_deep() { room[0] } else { down(n + 1).max(room[1]) }
        }
        let n = apart(|| {
            let _deep = Deep::begin();
            down(0)
        });
        assert!(n > 1000);
        assert!(!too_deep());
    }
}
