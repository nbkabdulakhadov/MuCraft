//! The bytes of a font file, shared by everything made from them.

use std::io;
use std::ops::{Deref, Range};
use std::path::Path;
use std::sync::Arc;

/// Bytes that are never copied: clones and parts of them point to the same
/// memory, which is a file mapped into it or data that was read.
#[derive(Clone)]
pub struct FontData {
    /// Points into what `_owner` keeps.
    p: *const u8,
    n: usize,
    _owner: Arc<dyn Send + Sync>,
}

// SAFETY: the bytes are never written, and the owner can be sent and shared.
unsafe impl Send for FontData {}
unsafe impl Sync for FontData {}

impl Deref for FontData {
    type Target = [u8];
    #[inline(always)]
    fn deref(&self) -> &[u8] {
        // SAFETY: the owner keeps the bytes as long as `self` lives, and
        // nothing writes them.
        unsafe { std::slice::from_raw_parts(self.p, self.n) }
    }
}

impl From<Vec<u8>> for FontData {
    fn from(v: Vec<u8>) -> FontData {
        // The heap block stays where it is when the vector moves.
        FontData { p: v.as_ptr(), n: v.len(), _owner: Arc::new(v) }
    }
}

impl From<Arc<[u8]>> for FontData {
    fn from(v: Arc<[u8]>) -> FontData {
        FontData { p: v.as_ptr(), n: v.len(), _owner: Arc::new(v) }
    }
}

impl From<&[u8]> for FontData {
    fn from(v: &[u8]) -> FontData {
        v.to_vec().into()
    }
}

impl FontData {
    /// A part of the bytes, or `None` when it is not inside them.
    pub fn part(&self, r: Range<usize>) -> Option<FontData> {
        let s = self.get(r)?;
        Some(FontData { p: s.as_ptr(), n: s.len(), _owner: self._owner.clone() })
    }

    /// An installed font file. Where the system can, it is mapped, so that of
    /// a large file only what is used gets read. The file must not be cut
    /// short while it is used (font packages replace files, which is fine).
    /// The paths of [`super::builtin`] work, too.
    pub fn open(path: &Path) -> io::Result<FontData> {
        if let Some(d) = super::builtin::open(path) {
            return Ok(d);
        }
        #[cfg(all(unix, target_pointer_width = "64"))]
        if let Some(d) = map::file(&std::fs::File::open(path)?) {
            return Ok(d);
        }
        std::fs::read(path).map(FontData::from)
    }
}

#[cfg(all(unix, target_pointer_width = "64"))]
mod map {
    use super::FontData;
    use std::ffi::{c_int, c_void};
    use std::os::fd::AsRawFd;
    use std::sync::Arc;

    // From the C library, which std is linked to already.
    extern "C" {
        fn mmap(at: *mut c_void, n: usize, prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut c_void;
        fn munmap(at: *mut c_void, n: usize) -> c_int;
    }
    const PROT_READ: c_int = 1;
    const MAP_PRIVATE: c_int = 2;

    struct Map(*mut c_void, usize);

    // SAFETY: the mapping can be read and removed from any thread.
    unsafe impl Send for Map {}
    unsafe impl Sync for Map {}

    impl Drop for Map {
        fn drop(&mut self) {
            // SAFETY: what mmap gave, once, with no reference left.
            unsafe { munmap(self.0, self.1) };
        }
    }

    pub fn file(f: &std::fs::File) -> Option<FontData> {
        let m = f.metadata().ok()?;
        let n = usize::try_from(m.len()).ok().filter(|&n| n > 0 && m.is_file())?;
        // SAFETY: a new private mapping of an open file.
        let p = unsafe { mmap(std::ptr::null_mut(), n, PROT_READ, MAP_PRIVATE, f.as_raw_fd(), 0) };
        if p as isize == -1 || p.is_null() {
            return None;
        }
        Some(FontData { p: p as *const u8, n, _owner: Arc::new(Map(p, n)) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_outlive_the_whole() {
        let path = std::env::temp_dir().join(format!("mucraft-data-{}", std::process::id()));
        std::fs::write(&path, b"0123456789").unwrap();
        for d in [FontData::open(&path).unwrap(), FontData::from(b"0123456789".to_vec()), FontData::from(&b"0123456789"[..])] {
            let p = d.part(2..5).unwrap();
            assert!(d.part(5..11).is_none());
            drop(d);
            assert_eq!(&p[..], b"234");
        }
        std::fs::write(&path, b"").unwrap();
        assert!(FontData::open(&path).unwrap().is_empty());
        let _ = std::fs::remove_file(&path);
        assert!(FontData::open(&path).is_err());
    }
}
