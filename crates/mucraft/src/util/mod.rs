//! Small internal utilities.

pub mod data;
pub mod deep;
pub mod file;
pub mod json;
pub mod letters;
pub mod stop;

/// Defines a function over slices that is also compiled for AVX2 and runs
/// that way where the processor has it.
macro_rules! wide {
    ($(#[$m:meta])* $v:vis fn $name:ident $(<$g:ident: $b:ident>)? ($($a:ident: $t:ty),* $(,)?) $body:block) => {
        $(#[$m])*
        $v fn $name $(<$g: $b>)? ($($a: $t),*) {
            #[inline(always)]
            fn plain $(<$g: $b>)? ($($a: $t),*) $body
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2")]
                unsafe fn avx2 $(<$g: $b>)? ($($a: $t),*) {
                    plain $(::<$g>)? ($($a),*)
                }
                if std::arch::is_x86_feature_detected!("avx2") {
                    // SAFETY: the processor has AVX2.
                    return unsafe { avx2 $(::<$g>)? ($($a),*) };
                }
            }
            plain $(::<$g>)? ($($a),*)
        }
    };
}
pub(crate) use wide;

/// Is told how much of how much is done, from any thread; long work stops
/// when it answers false.
pub type Watch<'a> = &'a (dyn Fn(usize, usize) -> bool + Sync);

/// What work that was stopped by its [`Watch`] ends with.
pub const STOPPED: &str = "stopped before the end";

use std::hash::{BuildHasherDefault, Hasher};

/// Fast non-cryptographic hasher for small integer keys (FxHash-style).
#[derive(Default, Clone, Copy)]
pub struct FxHasher {
    hash: u64,
}

const SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

impl FxHasher {
    #[inline]
    fn add(&mut self, w: u64) {
        self.hash = (self.hash.rotate_left(5) ^ w).wrapping_mul(SEED);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            self.add(u64::from_le_bytes(c.try_into().unwrap()));
        }
        for &b in chunks.remainder() {
            self.add(b as u64);
        }
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add(i as u64)
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add(i as u64)
    }
    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.add(i as u32 as u64)
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add(i)
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64)
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.hash
    }
}

pub type FxBuild = BuildHasherDefault<FxHasher>;
pub type FxHashMap<K, V> = std::collections::HashMap<K, V, FxBuild>;

/// What documents show as today and now: the seconds that a clock on the wall
/// has had since the start of 1970. `$SOURCE_DATE_EPOCH` sets it, for output
/// that stays the same.
pub fn local_time() -> f64 {
    if let Some(t) = std::env::var("SOURCE_DATE_EPOCH").ok().and_then(|t| t.parse().ok()) {
        return t;
    }
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    t + crate::js::tz::local().offset_at(t as i64).0 as f64
}

pub fn base64_encode(d: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(d.len().div_ceil(3) * 4);
    for c in d.chunks(3) {
        let v = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { DIGITS[(v >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

/// Decodes base64 (standard or URL-safe alphabet), skipping whitespace,
/// padding and other characters.
pub fn base64_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc = 0u32;
    let mut n = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        } as u32;
        acc = (acc << 6) | v;
        n += 1;
        if n == 4 {
            out.extend_from_slice(&[(acc >> 16) as u8, (acc >> 8) as u8, acc as u8]);
            acc = 0;
            n = 0;
        }
    }
    if n == 3 {
        out.extend_from_slice(&[(acc >> 10) as u8, (acc >> 2) as u8]);
    } else if n == 2 {
        out.push((acc >> 4) as u8);
    }
    out
}

pub mod codepage;
pub mod net;

/// How many bytes of memory this process has, or 0 when nobody says.
pub fn memory() -> usize {
    #[cfg(target_os = "linux")]
    {
        let s = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
        s.split(' ').nth(1).and_then(|p| p.parse::<usize>().ok()).unwrap_or(0) * 4096
    }
    #[cfg(all(unix, target_pointer_width = "64", not(target_os = "linux")))]
    {
        // The most that it ever had is all that is easily known.
        extern "C" {
            fn getrusage(who: i32, out: *mut [i64; 18]) -> i32;
        }
        let mut r = [0i64; 18];
        // SAFETY: the structure is two times of 16 bytes and 14 numbers.
        let ok = unsafe { getrusage(0, &mut r) } == 0;
        if ok { r[4].max(0) as usize * if cfg!(target_vendor = "apple") { 1 } else { 1024 } } else { 0 }
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        struct Counters {
            size: u32,
            faults: u32,
            most: usize,
            now: usize,
            rest: [usize; 6],
        }
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn K32GetProcessMemoryInfo(process: isize, out: *mut Counters, size: u32) -> i32;
        }
        let size = std::mem::size_of::<Counters>() as u32;
        let mut c = Counters { size, faults: 0, most: 0, now: 0, rest: [0; 6] };
        // SAFETY: the structure is as Windows defines it, and says its size.
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, size) } != 0;
        if ok { c.now } else { 0 }
    }
    #[cfg(not(any(windows, target_os = "linux", all(unix, target_pointer_width = "64"))))]
    {
        0
    }
}
