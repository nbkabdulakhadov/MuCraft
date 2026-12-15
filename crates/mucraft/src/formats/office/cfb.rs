//! Compound files (MS-CFB): the file system within a file that Office used
//! before its zip packages.

use std::collections::HashSet;

const MAGIC: &[u8] = b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1";
const END: u32 = 0xFFFF_FFFE;
/// Streams are cut off at this size.
const MAX_STREAM: usize = 1 << 30;

pub struct Cfb<'a> {
    d: &'a [u8],
    sector: usize,
    fat: Vec<u32>,
    mini_fat: Vec<u32>,
    mini: Vec<u8>,
    /// Streams below this size are in the mini stream.
    cutoff: u64,
    entries: Vec<Entry>,
}

struct Entry {
    name: String,
    /// 1 storage, 2 stream, 5 root.
    kind: u8,
    left: u32,
    right: u32,
    child: u32,
    start: u32,
    size: u64,
}

pub fn is_cfb(d: &[u8]) -> bool {
    d.starts_with(MAGIC)
}

fn u16_at(d: &[u8], p: usize) -> u16 {
    d.get(p..p + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(d: &[u8], p: usize) -> u32 {
    d.get(p..p + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl<'a> Cfb<'a> {
    pub fn open(d: &'a [u8]) -> Option<Cfb<'a>> {
        if !is_cfb(d) || d.len() < 512 {
            return None;
        }
        let shift = u16_at(d, 30);
        if !(7..=16).contains(&shift) {
            return None;
        }
        let sector = 1usize << shift;
        let mut f = Cfb { d, sector, fat: Vec::new(), mini_fat: Vec::new(), mini: Vec::new(), cutoff: u32_at(d, 56) as u64, entries: Vec::new() };
        // Sectors of the allocation table: 109 in the header, the rest in
        // sectors of their own.
        let mut list: Vec<u32> = (0..109).map(|i| u32_at(d, 76 + 4 * i)).collect();
        let (mut next, mut seen) = (u32_at(d, 68), 0);
        while next < END - 2 && seen < d.len() / sector + 1 {
            let s = f.sector(next);
            let n = sector / 4 - 1;
            list.extend((0..n).map(|i| u32_at(s, 4 * i)));
            next = u32_at(s, 4 * n);
            seen += 1;
        }
        for s in list.into_iter().filter(|s| *s < END - 2) {
            if f.fat.len() > d.len() / sector + sector {
                break;
            }
            let s = f.sector(s);
            let v: Vec<u32> = (0..sector / 4).map(|i| if s.is_empty() { u32::MAX } else { u32_at(s, 4 * i) }).collect();
            f.fat.extend(v);
        }
        let mut dir = f.chain(u32_at(d, 48), usize::MAX);
        // The last entry of a file that was cut off.
        dir.resize(dir.len().next_multiple_of(128), 0);
        for e in dir.chunks_exact(128) {
            let n = (u16_at(e, 64) as usize).min(64) / 2;
            let name: Vec<u16> = (0..n).map(|i| u16_at(e, 2 * i)).take_while(|c| *c != 0).collect();
            let mut size = u32_at(e, 120) as u64 | (u32_at(e, 124) as u64) << 32;
            if shift < 12 {
                size &= 0xFFFF_FFFF;
            }
            f.entries.push(Entry { name: String::from_utf16_lossy(&name), kind: e[66], left: u32_at(e, 68), right: u32_at(e, 72), child: u32_at(e, 76), start: u32_at(e, 116), size });
        }
        let root = f.entries.first()?;
        let (start, size) = (root.start, root.size);
        f.mini = f.chain(start, size.min(MAX_STREAM as u64) as usize);
        let m = f.chain(u32_at(d, 60), usize::MAX);
        f.mini_fat = m.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        Some(f)
    }

    fn sector(&self, n: u32) -> &'a [u8] {
        let at = (n as usize + 1).saturating_mul(self.sector).min(self.d.len());
        &self.d[at..(at + self.sector).min(self.d.len())]
    }

    fn chain(&self, start: u32, size: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut s = start;
        let mut steps = 0;
        while s < END - 2 && out.len() < size.min(MAX_STREAM) && steps <= self.fat.len() {
            let b = self.sector(s);
            if b.is_empty() {
                break;
            }
            out.extend_from_slice(b);
            s = self.fat.get(s as usize).copied().unwrap_or(END);
            steps += 1;
        }
        if size != usize::MAX {
            out.truncate(size);
        }
        out
    }

    fn read(&self, e: &Entry) -> Vec<u8> {
        let size = e.size.min(MAX_STREAM as u64) as usize;
        if e.size >= self.cutoff {
            return self.chain(e.start, size);
        }
        let mut out = Vec::with_capacity(size);
        let mut s = e.start;
        let mut steps = 0;
        while s < END - 2 && out.len() < size && steps <= self.mini_fat.len() {
            let at = (s as usize * 64).min(self.mini.len());
            out.extend_from_slice(&self.mini[at..(at + 64).min(self.mini.len())]);
            s = self.mini_fat.get(s as usize).copied().unwrap_or(END);
            steps += 1;
        }
        out.truncate(size);
        out
    }

    fn children(&self, of: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut open = vec![self.entries.get(of).map_or(u32::MAX, |e| e.child)];
        let mut seen = HashSet::new();
        while let Some(i) = open.pop() {
            let Some(e) = self.entries.get(i as usize) else { continue };
            if seen.insert(i) {
                out.push(i as usize);
                open.extend([e.right, e.left]);
            }
        }
        out
    }

    fn find(&self, path: &str) -> Option<usize> {
        path.split('/').filter(|p| !p.is_empty()).try_fold(0, |at, name| self.children(at).into_iter().find(|&i| self.entries[i].name.eq_ignore_ascii_case(name)))
    }

    /// The contents of a stream by its path.
    pub fn stream(&self, path: &str) -> Option<Vec<u8>> {
        let e = &self.entries[self.find(path)?];
        (e.kind == 2).then(|| self.read(e))
    }

    /// Names of what a storage ("" for the root) holds.
    pub fn list(&self, path: &str) -> Vec<String> {
        self.find(path).map(|i| self.children(i).into_iter().map(|i| self.entries[i].name.clone()).collect()).unwrap_or_default()
    }

    pub fn has(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    /// Title and author from the summary information.
    pub fn summary(&self) -> (String, String) {
        let d = self.stream("\u{5}SummaryInformation").unwrap_or_default();
        let at = u32_at(&d, 44) as usize;
        let Some(s) = d.get(at..) else { return Default::default() };
        let mut page = 1252;
        let mut out = [String::new(), String::new()];
        for pass in 0..2 {
            for i in 0..(u32_at(s, 4) as usize).min(256) {
                let (id, p) = (u32_at(s, 8 + 8 * i), u32_at(s, 12 + 8 * i) as usize);
                match (pass, id, u32_at(s, p)) {
                    (0, 1, 2) => page = u16_at(s, p + 4),
                    (1, 2 | 4, 0x1E) => {
                        let n = u32_at(s, p + 4) as usize;
                        let b = s.get(p + 8..(p + 8).saturating_add(n).min(s.len())).unwrap_or(&[]);
                        let b = &b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())];
                        out[(id == 4) as usize] = crate::util::codepage::decode(page, b);
                    }
                    (1, 2 | 4, 0x1F) => {
                        let n = u32_at(s, p + 4) as usize;
                        let u: Vec<u16> = (0..n.min(4096)).map(|i| u16_at(s, p + 8 + 2 * i)).take_while(|c| *c != 0).collect();
                        out[(id == 4) as usize] = String::from_utf16_lossy(&u);
                    }
                    _ => {}
                }
            }
        }
        let [t, a] = out;
        (t, a)
    }
}

/// A file with these streams in its root, for tests.
#[cfg(test)]
pub(super) fn make(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut d = MAGIC.to_vec();
    d.resize(512, 0);
    d[26..34].copy_from_slice(&[3, 0, 0xFE, 0xFF, 9, 0, 6, 0]);
    d[60..64].copy_from_slice(&END.to_le_bytes());
    d[68..72].copy_from_slice(&END.to_le_bytes());
    d[44] = 1;
    (1..109).for_each(|i| d[76 + 4 * i..80 + 4 * i].fill(0xFF));
    // Sector 0 is the allocation table, then comes the directory.
    let dir_sectors = (files.len() + 1).div_ceil(4);
    let mut fat = vec![0xFFFF_FFFDu32];
    let chain = |fat: &mut Vec<u32>, n: usize| {
        let at = fat.len() as u32;
        (1..n as u32).for_each(|i| fat.push(at + i));
        fat.push(END);
        at
    };
    let dir = chain(&mut fat, dir_sectors);
    d[48..52].copy_from_slice(&dir.to_le_bytes());
    let mut names = Vec::new();
    let mut body = Vec::new();
    let mut entry = |name: &str, kind: u8, right: u32, child: u32, start: u32, size: usize| {
        let mut e = vec![0u8; 128];
        for (i, c) in name.encode_utf16().enumerate() {
            e[2 * i..2 * i + 2].copy_from_slice(&c.to_le_bytes());
        }
        e[64] = 2 * name.encode_utf16().count() as u8 + 2;
        e[66] = kind;
        for (p, v) in [(68, u32::MAX), (72, right), (76, child), (116, start), (120, size as u32)] {
            e[p..p + 4].copy_from_slice(&v.to_le_bytes());
        }
        names.extend(e);
    };
    entry("Root Entry", 5, u32::MAX, 1, END, 0);
    for (i, (name, data)) in files.iter().enumerate() {
        let start = chain(&mut fat, data.len().div_ceil(512).max(1));
        entry(name, 2, if i + 1 < files.len() { i as u32 + 2 } else { u32::MAX }, u32::MAX, start, data.len());
        body.extend_from_slice(data);
        body.resize(body.len().next_multiple_of(512).max(512 * (start as usize - dir_sectors)), 0);
    }
    assert!(fat.len() <= 128);
    fat.resize(128, u32::MAX);
    d.extend(fat.iter().flat_map(|v| v.to_le_bytes()));
    names.resize(512 * dir_sectors, 0);
    d.extend(names);
    d.extend(body);
    d
}
