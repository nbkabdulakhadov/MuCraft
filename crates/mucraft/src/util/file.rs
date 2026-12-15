//! Reading and writing whole files, large ones with several threads: most
//! of the time goes into copying between the program and the system, which
//! every core can do on its own.

use crate::codec::{par_map, threads};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::Arc;

/// Files below this size are handled in one go.
const LARGE: usize = 4 << 20;

#[cfg(unix)]
fn fill(f: &File, buf: &mut [u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(f, buf, at)
}

/// Reads a file into memory that can be shared.
pub fn read(path: &Path) -> io::Result<Arc<[u8]>> {
    let mut f = File::open(path)?;
    let meta = f.metadata()?;
    let len = if meta.is_file() { meta.len() as usize } else { 0 };
    if len == 0 {
        let mut v = Vec::new();
        f.read_to_end(&mut v)?;
        return Ok(Arc::from(v));
    }
    // Fresh zeroed memory costs nothing until it is written.
    // SAFETY: zeros are valid bytes.
    let mut buf: Arc<[u8]> = unsafe { Arc::<[u8]>::new_zeroed_slice(len).assume_init() };
    let b = Arc::get_mut(&mut buf).expect("not shared yet");
    #[cfg(unix)]
    if len >= LARGE && threads() > 1 {
        let size = (len.div_ceil(threads())).max(1 << 20).next_multiple_of(1 << 16);
        let parts: Vec<(u64, std::sync::Mutex<&mut [u8]>)> = b.chunks_mut(size).enumerate().map(|(i, p)| ((i * size) as u64, std::sync::Mutex::new(p))).collect();
        let done = par_map(&parts, |(at, p)| fill(&f, &mut p.lock().unwrap_or_else(|e| e.into_inner()), *at));
        done.into_iter().collect::<io::Result<()>>()?;
        drop(parts);
        return Ok(buf);
    }
    f.read_exact(b)?;
    Ok(buf)
}

/// Writes pieces of data one after the other into a file.
pub fn write(path: &Path, parts: &[&[u8]]) -> io::Result<()> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let f = File::create(path)?;
    #[cfg(unix)]
    if len >= LARGE && threads() > 1 && f.metadata().is_ok_and(|m| m.is_file()) {
        use std::os::unix::fs::FileExt;
        f.set_len(len as u64)?;
        // Work of about the same size for all.
        let size = (len / (2 * threads())).clamp(1 << 18, 8 << 20);
        let mut jobs: Vec<Vec<(u64, &[u8])>> = vec![Vec::new()];
        let (mut at, mut full) = (0u64, 0);
        for p in parts {
            for p in p.chunks(size) {
                if full >= size {
                    jobs.push(Vec::new());
                    full = 0;
                }
                jobs.last_mut().unwrap().push((at, p));
                at += p.len() as u64;
                full += p.len();
            }
        }
        return par_map(&jobs, |j| j.iter().try_for_each(|(at, p)| f.write_all_at(p, *at))).into_iter().collect();
    }
    let mut f = io::BufWriter::with_capacity(1 << 16, f);
    parts.iter().try_for_each(|p| f.write_all(p))?;
    f.flush()
}
