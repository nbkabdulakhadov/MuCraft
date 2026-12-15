//! Image codecs and the PNG encoder.

pub mod bmp;
pub mod ccitt;
pub mod gif;
pub mod jbig2;
pub mod jpeg;
pub mod jpx;
pub mod jxr;
pub mod png;
pub mod raster;
pub mod simd;
pub mod tiff;
pub mod webp;

/// Worker threads for one decode (capped: image decoding runs inside
/// renderers that may be parallel already).
pub(crate) fn threads() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    match LIMIT.load(std::sync::atomic::Ordering::Relaxed) {
        0 => *N.get_or_init(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).min(16)),
        n => n,
    }
}

static LIMIT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Sets how many threads one page or image may use (0: one per core, at
/// most 16). Programs that render pages in parallel themselves set this to
/// what is left for each page. To be called before anything is decoded.
pub fn set_threads(n: usize) {
    LIMIT.store(n.min(64), std::sync::atomic::Ordering::Relaxed);
}

mod pool {
    //! A process-wide pool of worker threads running borrowed closures.
    //! [`run_all`] returns only once every closure it was given has
    //! finished, which is what makes lending them non-`'static` data sound.
    //! A caller waiting for its closures runs queued ones meanwhile, so
    //! nested use cannot deadlock.

    use std::collections::VecDeque;
    use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
    use std::time::Duration;

    type Task = Box<dyn FnOnce() + Send + 'static>;

    struct Pool {
        queue: Mutex<VecDeque<Task>>,
        ready: Condvar,
        /// Workers started so far.
        workers: Mutex<usize>,
    }

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The pool, with a worker for each of `tasks` as far as there are
    /// cores: small work starts few threads.
    fn pool(tasks: usize) -> &'static Pool {
        static POOL: OnceLock<&'static Pool> = OnceLock::new();
        let p: &'static Pool = POOL.get_or_init(|| Box::leak(Box::new(Pool { queue: Mutex::new(VecDeque::new()), ready: Condvar::new(), workers: Mutex::new(0) })));
        let want = tasks.min(super::threads().saturating_sub(1));
        let mut n = lock(&p.workers);
        while *n < want {
            let i = *n;
            *n += 1;
            {
                let _ = std::thread::Builder::new().name(format!("mucraft-{i}")).spawn(move || loop {
                    let task = {
                        let mut q = lock(&p.queue);
                        loop {
                            if let Some(t) = q.pop_front() {
                                break t;
                            }
                            q = p.ready.wait(q).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    task();
                });
            }
        }
        p
    }

    struct Done {
        state: Mutex<(usize, Option<Box<dyn std::any::Any + Send>>)>,
        cv: Condvar,
    }

    /// Runs every task, on the pool and on this thread, and returns when
    /// all have finished; a panic in one is raised again here afterwards.
    pub fn run_all<'a>(tasks: Vec<Box<dyn FnOnce() + Send + 'a>>) {
        let mut tasks = tasks.into_iter();
        let Some(first) = tasks.next() else { return };
        let rest = tasks.len();
        if rest == 0 {
            first();
            return;
        }
        let p = pool(rest);
        let done = Arc::new(Done { state: Mutex::new((0, None)), cv: Condvar::new() });
        for t in tasks {
            let d = done.clone();
            let job: Box<dyn FnOnce() + Send + 'a> = Box::new(move || {
                let r = catch_unwind(AssertUnwindSafe(t));
                let mut g = lock(&d.state);
                g.0 += 1;
                if let Err(e) = r {
                    g.1.get_or_insert(e);
                }
                d.cv.notify_all();
            });
            // SAFETY: only the lifetime changes. This function does not
            // return (or unwind) before the counter shows that every job
            // has run to its end, so what the job borrows outlives it.
            let job: Task = unsafe { std::mem::transmute::<Box<dyn FnOnce() + Send + 'a>, Task>(job) };
            lock(&p.queue).push_back(job);
            p.ready.notify_one();
        }
        let r = catch_unwind(AssertUnwindSafe(first));
        loop {
            if lock(&done.state).0 == rest {
                break;
            }
            // Help with queued work (ours or anyone's) while waiting.
            let next = lock(&p.queue).pop_front();
            if let Some(t) = next {
                t();
                continue;
            }
            let g = lock(&done.state);
            if g.0 < rest {
                let _ = done.cv.wait_timeout(g, Duration::from_micros(200));
            }
        }
        if let Some(e) = lock(&done.state).1.take() {
            resume_unwind(e);
        }
        if let Err(e) = r {
            resume_unwind(e);
        }
    }
}

/// Runs `f` over consecutive bands of whole rows (`row_len` items each) of
/// `data`, giving it each band's first row and its slice, on all cores
/// when there are at least `2 · min_rows` rows.
pub(crate) fn par_bands<T: Send, F: Fn(usize, &mut [T]) + Sync>(data: &mut [T], row_len: usize, min_rows: usize, f: F) {
    let rows = data.len().checked_div(row_len).unwrap_or(0);
    let threads = threads();
    if threads <= 1 || rows < min_rows.max(1) * 2 {
        f(0, data);
        return;
    }
    let per = rows.div_ceil(threads).max(min_rows);
    let f = &f;
    let tasks: Vec<Box<dyn FnOnce() + Send + '_>> = data
        .chunks_mut(per * row_len)
        .enumerate()
        .map(|(i, band)| Box::new(move || f(i * per, band)) as Box<dyn FnOnce() + Send + '_>)
        .collect();
    pool::run_all(tasks);
}

/// `f` over every item on all cores (items are taken in order, one at a
/// time, by whichever thread is free); the results in item order.
pub(crate) fn par_map<T: Sync, R: Send, F: Fn(&T) -> R + Sync>(items: &[T], f: F) -> Vec<R> {
    let threads = threads().min(items.len());
    if threads <= 1 {
        return items.iter().map(f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let parts: Vec<std::sync::Mutex<Vec<(usize, R)>>> = (0..threads).map(|_| std::sync::Mutex::new(Vec::new())).collect();
    let (f, next) = (&f, &next);
    let tasks: Vec<Box<dyn FnOnce() + Send + '_>> = parts
        .iter()
        .map(|part| {
            Box::new(move || {
                let mut local = Vec::new();
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    local.push((i, f(item)));
                }
                *part.lock().unwrap_or_else(|e| e.into_inner()) = local;
            }) as Box<dyn FnOnce() + Send + '_>
        })
        .collect();
    pool::run_all(tasks);
    let mut out: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
    for part in parts {
        for (i, r) in part.into_inner().unwrap_or_else(|e| e.into_inner()) {
            out[i] = Some(r);
        }
    }
    out.into_iter().map(|r| r.expect("every item is mapped")).collect()
}
