//! ZIP archives: a reader (stored and deflated entries, ZIP64 sizes) and a
//! writer.

use crate::filter::inflate::inflate_raw;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    method: u16,
    comp_size: u64,
    size: u64,
    offset: u64,
}

pub struct Zip {
    data: Arc<[u8]>,
    pub entries: Vec<Entry>,
}

fn u16le(d: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*d.get(p)?, *d.get(p + 1)?]))
}
fn u32le(d: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_le_bytes([*d.get(p)?, *d.get(p + 1)?, *d.get(p + 2)?, *d.get(p + 3)?]))
}
fn u64le(d: &[u8], p: usize) -> Option<u64> {
    Some(u32le(d, p)? as u64 | (u32le(d, p + 4)? as u64) << 32)
}

impl Zip {
    pub fn is_zip(d: &[u8]) -> bool {
        d.len() >= 4 && &d[..4] == b"PK\x03\x04"
    }

    pub fn open(data: Arc<[u8]>) -> Option<Zip> {
        let d: &[u8] = &data;
        // End of central directory (search backwards over the comment).
        let start = d.len().saturating_sub(65536 + 22);
        let eocd = (start..d.len().saturating_sub(21)).rev().find(|&i| &d[i..i + 4] == b"PK\x05\x06")?;
        let mut count = u16le(d, eocd + 10)? as u64;
        let mut cd = u32le(d, eocd + 16)? as u64;
        // ZIP64 end of central directory locator.
        if eocd >= 20 && &d[eocd - 20..eocd - 16] == b"PK\x06\x07" {
            let z64 = u64le(d, eocd - 12)? as usize;
            if d.get(z64..z64 + 4) == Some(b"PK\x06\x06") {
                count = u64le(d, z64 + 32)?;
                cd = u64le(d, z64 + 48)?;
            }
        }
        let mut entries = Vec::new();
        let mut p = cd as usize;
        for _ in 0..count.min(1 << 20) {
            if d.get(p..p + 4) != Some(b"PK\x01\x02") {
                break;
            }
            let method = u16le(d, p + 10)?;
            let mut comp_size = u32le(d, p + 20)? as u64;
            let mut size = u32le(d, p + 24)? as u64;
            let nlen = u16le(d, p + 28)? as usize;
            let xlen = u16le(d, p + 30)? as usize;
            let clen = u16le(d, p + 32)? as usize;
            let mut offset = u32le(d, p + 42)? as u64;
            let name = String::from_utf8_lossy(d.get(p + 46..p + 46 + nlen)?).into_owned();
            // ZIP64 extra field.
            let mut x = p + 46 + nlen;
            let xend = x + xlen;
            while x + 4 <= xend {
                let id = u16le(d, x)?;
                let sz = u16le(d, x + 2)? as usize;
                if id == 1 {
                    let mut q = x + 4;
                    if size == 0xFFFF_FFFF {
                        size = u64le(d, q)?;
                        q += 8;
                    }
                    if comp_size == 0xFFFF_FFFF {
                        comp_size = u64le(d, q)?;
                        q += 8;
                    }
                    if offset == 0xFFFF_FFFF {
                        offset = u64le(d, q)?;
                    }
                }
                x += 4 + sz;
            }
            entries.push(Entry { name, method, comp_size, size, offset });
            p += 46 + nlen + xlen + clen;
        }
        Some(Zip { data, entries })
    }

    pub fn find(&self, name: &str) -> Option<&Entry> {
        let n = name.trim_start_matches('/');
        self.entries.iter().find(|e| e.name == n).or_else(|| self.entries.iter().find(|e| e.name.eq_ignore_ascii_case(n)))
    }

    pub fn read(&self, e: &Entry) -> Option<Vec<u8>> {
        let d: &[u8] = &self.data;
        let p = e.offset as usize;
        if d.get(p..p + 4) != Some(b"PK\x03\x04") {
            return None;
        }
        let nlen = u16le(d, p + 26)? as usize;
        let xlen = u16le(d, p + 28)? as usize;
        let s = p + 30 + nlen + xlen;
        let end = s.checked_add(e.comp_size as usize)?.min(d.len());
        let raw = d.get(s..end)?;
        match e.method {
            0 => Some(raw.to_vec()),
            8 => Some(inflate_raw(raw, e.size.min(1 << 30) as usize).0),
            _ => None,
        }
    }

    pub fn read_name(&self, name: &str) -> Option<Vec<u8>> {
        self.read(self.find(name)?)
    }
}

/// Resolves a relative path inside the archive against a base file path.
pub fn resolve_path(base: &str, rel: &str) -> String {
    let rel = rel.split('#').next().unwrap_or("");
    let rel = percent_decode(rel);
    if let Some(abs) = rel.strip_prefix('/') {
        return normalize(abs);
    }
    let dir = match base.rfind('/') {
        Some(i) => &base[..i + 1],
        None => "",
    };
    normalize(&format!("{dir}{rel}"))
}

fn normalize(p: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for s in p.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(Ok(v)) = s.get(i + 1..i + 3).map(|h| u8::from_str_radix(h, 16)) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Writes an archive: entries one after the other, then their directory.
#[derive(Default)]
pub struct ZipWriter {
    out: Vec<u8>,
    directory: Vec<u8>,
    count: u64,
}

impl ZipWriter {
    pub fn new() -> ZipWriter {
        ZipWriter::default()
    }

    /// Adds a file; `pack` says whether to compress it, which is no use for
    /// images and PDF files.
    pub fn add(&mut self, name: &str, data: &[u8], pack: bool) {
        let packed = if pack { crate::filter::deflate::deflate_raw(data, 6, Vec::new()) } else { Vec::new() };
        let (method, body) = if pack && packed.len() < data.len() { (8u16, &packed[..]) } else { (0, data) };
        let at = self.out.len() as u64;
        let large = data.len() as u64 >= u32::MAX as u64 || at >= u32::MAX as u64;
        let short = |v: u64| if large { u32::MAX } else { v as u32 };
        let mut head = Vec::with_capacity(26);
        // Names are UTF-8; the time is the first of 1980.
        for v in [if large { 45u16 } else { 20 }, 0x800, method, 0, 0x21] {
            head.extend(v.to_le_bytes());
        }
        for v in [crate::filter::checksum::crc32(data), short(body.len() as u64), short(data.len() as u64)] {
            head.extend(v.to_le_bytes());
        }
        head.extend((name.len() as u16).to_le_bytes());
        let sizes = [data.len() as u64, body.len() as u64];
        let extra = |v: &[u64]| {
            let mut e = Vec::new();
            if large {
                e.extend(1u16.to_le_bytes());
                e.extend((v.len() as u16 * 8).to_le_bytes());
                v.iter().for_each(|v| e.extend(v.to_le_bytes()));
            }
            e
        };
        let (here, there) = (extra(&sizes), extra(&[sizes[0], sizes[1], at]));
        self.out.extend(b"PK\x03\x04");
        self.out.extend(&head);
        self.out.extend((here.len() as u16).to_le_bytes());
        self.out.extend(name.bytes());
        self.out.extend(here);
        self.out.extend(body);
        self.directory.extend(b"PK\x01\x02");
        self.directory.extend([45, 0]);
        self.directory.extend(&head);
        self.directory.extend((there.len() as u16).to_le_bytes());
        self.directory.extend([0; 10]);
        self.directory.extend(short(at).to_le_bytes());
        self.directory.extend(name.bytes());
        self.directory.extend(there);
        self.count += 1;
    }

    pub fn finish(mut self) -> Vec<u8> {
        let (at, size) = (self.out.len() as u64, self.directory.len() as u64);
        self.out.append(&mut self.directory);
        let large = at >= u32::MAX as u64 || self.count >= 0xFFFF;
        if large {
            let end = self.out.len() as u64;
            self.out.extend(b"PK\x06\x06");
            self.out.extend(44u64.to_le_bytes());
            self.out.extend([45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            for v in [self.count, self.count, size, at] {
                self.out.extend(v.to_le_bytes());
            }
            self.out.extend(b"PK\x06\x07\0\0\0\0");
            self.out.extend(end.to_le_bytes());
            self.out.extend(1u32.to_le_bytes());
        }
        self.out.extend(b"PK\x05\x06\0\0\0\0");
        self.out.extend([self.count.min(0xFFFF) as u16; 2].iter().flat_map(|v| v.to_le_bytes()));
        self.out.extend((size.min(u32::MAX as u64) as u32).to_le_bytes());
        self.out.extend((if large { u32::MAX } else { at as u32 }).to_le_bytes());
        self.out.extend([0, 0]);
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_and_read() {
        let mut w = ZipWriter::new();
        let text = "line\n".repeat(500);
        w.add("a/ü.txt", text.as_bytes(), true);
        w.add("b.bin", &[1, 2, 3], true);
        w.add("c.bin", &[], false);
        let d = w.finish();
        assert!(d.len() < 600);
        let z = Zip::open(d.into()).unwrap();
        assert_eq!(z.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["a/ü.txt", "b.bin", "c.bin"]);
        assert_eq!((z.read_name("a/ü.txt").unwrap(), z.read_name("b.bin").unwrap(), z.read_name("c.bin").unwrap()), (text.into_bytes(), vec![1, 2, 3], vec![]));
    }
}
