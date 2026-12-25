//! The bytes of a file, shared by everything made from them.

use std::io;
use std::ops::{Deref, Range};
use std::path::Path;
use std::sync::Arc;

/// Bytes that are never copied: clones and parts of them point to the same
/// memory, which is a file mapped into it or data that was read.
#[derive(Clone)]
pub struct Data {
    /// Points into what `owner` keeps.
    p: *const u8,
    n: usize,
    owner: Owner,
}

#[derive(Clone)]
enum Owner {
    #[cfg(all(unix, target_pointer_width = "64"))]
    Map(Arc<map::Map>),
    Memory(#[allow(dead_code)] Arc<dyn Send + Sync>),
}

// SAFETY: the bytes are never written, and the owner can be sent and shared.
unsafe impl Send for Data {}
unsafe impl Sync for Data {}

impl Deref for Data {
    type Target = [u8];
    #[inline(always)]
    fn deref(&self) -> &[u8] {
        // SAFETY: the owner keeps the bytes as long as `self` lives, and
        // nothing writes them.
        unsafe { std::slice::from_raw_parts(self.p, self.n) }
    }
}

impl From<Vec<u8>> for Data {
    fn from(v: Vec<u8>) -> Data {
        // The heap block stays where it is when the vector moves.
        Data { p: v.as_ptr(), n: v.len(), owner: Owner::Memory(Arc::new(v)) }
    }
}

impl From<Arc<[u8]>> for Data {
    fn from(v: Arc<[u8]>) -> Data {
        Data { p: v.as_ptr(), n: v.len(), owner: Owner::Memory(Arc::new(v)) }
    }
}

impl From<&[u8]> for Data {
    fn from(v: &[u8]) -> Data {
        v.to_vec().into()
    }
}

impl Data {
    /// A part of the bytes, or `None` when it is not inside them.
    pub fn part(&self, r: Range<usize>) -> Option<Data> {
        let s = self.get(r)?;
        Some(Data { p: s.as_ptr(), n: s.len(), owner: self.owner.clone() })
    }

    /// A file. Where the system can, it is mapped, so that of a large one only
    /// what is used gets read. It must not be cut short or written to while it
    /// is used; another file in its place is fine.
    pub fn map(path: &Path) -> io::Result<Data> {
        #[cfg(all(unix, target_pointer_width = "64"))]
        if let Some(d) = map::file(&std::fs::File::open(path)?) {
            return Ok(d);
        }
        super::file::read(path).map(Data::from)
    }

    /// Whether this is a mapped file.
    pub fn is_mapped(&self) -> bool {
        !matches!(self.owner, Owner::Memory(_))
    }

    /// Gives back the memory that holds a mapped file: the system has it, or
    /// reads it again when it is needed. Does nothing with other data.
    pub fn rest(&self) {
        #[cfg(all(unix, target_pointer_width = "64"))]
        if let Owner::Map(m) = &self.owner {
            m.rest();
        }
    }
}

#[cfg(all(unix, target_pointer_width = "64"))]
mod map {
    use super::{Data, Owner};
    use std::ffi::{c_int, c_void};
    use std::os::fd::AsRawFd;
    use std::sync::Arc;

    // From the C library, which std is linked to already.
    extern "C" {
        fn mmap(at: *mut c_void, n: usize, prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut c_void;
        fn munmap(at: *mut c_void, n: usize) -> c_int;
        fn madvise(at: *mut c_void, n: usize, advice: c_int) -> c_int;
    }
    const PROT_READ: c_int = 1;
    const MAP_PRIVATE: c_int = 2;
    const MADV_DONTNEED: c_int = 4;

    pub struct Map(*mut c_void, usize);

    // SAFETY: the mapping can be read and removed from any thread.
    unsafe impl Send for Map {}
    unsafe impl Sync for Map {}

    impl Map {
        pub fn rest(&self) {
            // SAFETY: nothing was ever written into the mapping, so what is
            // read from it later is the file again.
            unsafe { madvise(self.0, self.1, MADV_DONTNEED) };
        }
    }

    impl Drop for Map {
        fn drop(&mut self) {
            // SAFETY: what mmap gave, once, with no reference left.
            unsafe { munmap(self.0, self.1) };
        }
    }

    pub fn file(f: &std::fs::File) -> Option<Data> {
        let m = f.metadata().ok()?;
        let n = usize::try_from(m.len()).ok().filter(|&n| n > 0 && m.is_file())?;
        // SAFETY: a new private mapping of an open file.
        let p = unsafe { mmap(std::ptr::null_mut(), n, PROT_READ, MAP_PRIVATE, f.as_raw_fd(), 0) };
        if p as isize == -1 || p.is_null() {
            return None;
        }
        Some(Data { p: p as *const u8, n, owner: Owner::Map(Arc::new(Map(p, n))) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_outlive_the_whole() {
        let path = std::env::temp_dir().join(format!("mucraft-data-{}", std::process::id()));
        std::fs::write(&path, b"0123456789").unwrap();
        for d in [Data::map(&path).unwrap(), Data::from(b"0123456789".to_vec()), Data::from(&b"0123456789"[..])] {
            let p = d.part(2..5).unwrap();
            assert!(d.part(5..11).is_none());
            drop(d);
            p.rest();
            assert_eq!(&p[..], b"234");
        }
        std::fs::write(&path, b"").unwrap();
        assert!(Data::map(&path).unwrap().is_empty());
        let _ = std::fs::remove_file(&path);
        assert!(Data::map(&path).is_err());
    }
}
