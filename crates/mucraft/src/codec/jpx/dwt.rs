//! Inverse wavelet transform (ISO/IEC 15444-1 Annex F), a row at a time.
//!
//! A row's low and high samples are lifted as two halves before they are
//! interleaved, and the vertical lifting runs all its steps in one pass over
//! a few rows as each pair of rows comes in, so both directions vectorise and
//! a resolution is made without ever being held apart from what is asked
//! for. The symmetric extension is in which rows and samples are read: what
//! is mirrored about an end stays mirrored through every step.

use crate::codec::par_bands;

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
pub(super) use wide;

/// Symmetric extension of index `k` into `0..n`.
#[inline]
fn mirror(k: i64, n: i64) -> i64 {
    if (0..n).contains(&k) {
        return k;
    }
    if n <= 1 {
        return 0;
    }
    let k = k.rem_euclid(2 * (n - 1));
    k.min(2 * (n - 1) - k)
}

const A97: f32 = -1.586_134_3;
const B97: f32 = -0.052_980_118;
const G97: f32 = 0.882_911_1;
const D97: f32 = 0.443_506_87;
const K97: f32 = 1.230_174_1;

/// The two wavelets, as sample types: `f32` runs the irreversible 9/7,
/// `i32` the reversible 5/3.
pub trait Wavelet: Copy + Default + Send + Sync {
    /// A lone sample at an odd coordinate.
    fn half(x: &mut [Self]);
    /// Scaling of the low (`true`) or high samples before the steps.
    fn scale(x: &mut [Self], low: bool);
    /// The lifting steps, each on low (`true`) or high samples.
    const STEPS: &'static [bool];
    /// Step `k` on samples `dst` from their neighbours `a` and `b`.
    fn step(k: usize, dst: &mut [Self], a: &[Self], b: &[Self]);
    /// All steps on columns: takes the next low and high rows (`high` at an
    /// odd position m), puts the finished high row m − LAG into `out`, and
    /// leaves the finished low row m − LAG + 1 in `kept[LOW]`.
    fn columns(low: &[Self], high: &[Self], kept: &mut [Vec<Self>; 4], out: &mut [Self]);
    const LAG: i64;
    const LOW: usize;
}

wide! {
    fn columns97(low: &[f32], high: &[f32], d: &mut [f32], s1: &mut [f32], d1: &mut [f32], s2: &mut [f32], out: &mut [f32]) {
        let n = low.len();
        let (high, d, s1, d1, s2, out) = (&high[..n], &mut d[..n], &mut s1[..n], &mut d1[..n], &mut s2[..n], &mut out[..n]);
        for x in 0..n {
            let h = high[x] * (1.0 / K97);
            let a = low[x] * K97 - D97 * (d[x] + h);
            let b = d[x] - G97 * (s1[x] + a);
            let c = s1[x] - B97 * (d1[x] + b);
            out[x] = d1[x] - A97 * (s2[x] + c);
            (d[x], s1[x], d1[x], s2[x]) = (h, a, b, c);
        }
    }
}

wide! {
    fn columns53(low: &[i32], high: &[i32], d: &mut [i32], s1: &mut [i32], out: &mut [i32]) {
        let n = low.len();
        let (high, d, s1, out) = (&high[..n], &mut d[..n], &mut s1[..n], &mut out[..n]);
        for x in 0..n {
            let h = high[x];
            let a = low[x].wrapping_sub(d[x].wrapping_add(h).wrapping_add(2) >> 2);
            out[x] = d[x].wrapping_add(s1[x].wrapping_add(a) >> 1);
            (d[x], s1[x]) = (h, a);
        }
    }
}

impl Wavelet for f32 {
    #[inline(always)]
    fn half(x: &mut [f32]) {
        x.iter_mut().for_each(|v| *v /= 2.0);
    }
    #[inline(always)]
    fn scale(x: &mut [f32], low: bool) {
        let s = if low { K97 } else { 1.0 / K97 };
        x.iter_mut().for_each(|v| *v *= s);
    }
    const STEPS: &'static [bool] = &[true, false, true, false];
    #[inline(always)]
    fn step(k: usize, dst: &mut [f32], a: &[f32], b: &[f32]) {
        let c = [D97, G97, B97, A97][k];
        for ((d, &l), &r) in dst.iter_mut().zip(a).zip(b) {
            *d -= c * (l + r);
        }
    }
    fn columns(low: &[f32], high: &[f32], kept: &mut [Vec<f32>; 4], out: &mut [f32]) {
        let [d, s1, d1, s2] = kept;
        columns97(low, high, d, s1, d1, s2, out);
    }
    const LAG: i64 = 4;
    const LOW: usize = 3;
}

impl Wavelet for i32 {
    #[inline(always)]
    fn half(x: &mut [i32]) {
        x.iter_mut().for_each(|v| *v /= 2);
    }
    #[inline(always)]
    fn scale(_: &mut [i32], _: bool) {}
    const STEPS: &'static [bool] = &[true, false];
    #[inline(always)]
    fn step(k: usize, dst: &mut [i32], a: &[i32], b: &[i32]) {
        if k == 0 {
            for ((d, &l), &r) in dst.iter_mut().zip(a).zip(b) {
                *d = d.wrapping_sub(l.wrapping_add(r).wrapping_add(2) >> 2);
            }
        } else {
            for ((d, &l), &r) in dst.iter_mut().zip(a).zip(b) {
                *d = d.wrapping_add(l.wrapping_add(r) >> 1);
            }
        }
    }
    fn columns(low: &[i32], high: &[i32], kept: &mut [Vec<i32>; 4], out: &mut [i32]) {
        let [d, s1, ..] = kept;
        columns53(low, high, d, s1, out);
    }
    const LAG: i64 = 2;
    const LOW: usize = 1;
}

/// The samples of a subband, or of a whole resolution, with their origin.
#[derive(Clone, Copy)]
pub struct Sub<'a, T> {
    pub buf: &'a [T],
    pub w: usize,
    pub x0: i64,
    pub y0: i64,
}

impl<'a, T: Copy + Default> Sub<'a, T> {
    /// Row `i` of the band (counted from its origin).
    fn row(&self, i: i64) -> Option<&'a [T]> {
        if i < 0 || self.w == 0 {
            return None;
        }
        self.buf.get(i as usize * self.w..(i as usize + 1) * self.w)
    }

    /// Copies the `n` samples at `x`… of row `y` (coordinates of the band's
    /// plane) into `out`, zeros where the band has none.
    fn gather(&self, out: &mut Vec<T>, x: i64, y: i64, n: usize) {
        let c0 = x - self.x0;
        out.clear();
        match self.row(y - self.y0) {
            Some(r) if c0 >= 0 && c0 as usize + n <= r.len() => out.extend_from_slice(&r[c0 as usize..c0 as usize + n]),
            Some(r) => out.extend((0..n as i64).map(|k| if c0 + k >= 0 { r.get((c0 + k) as usize).copied().unwrap_or_default() } else { T::default() })),
            None => out.resize(n, T::default()),
        }
    }
}

/// `dst` holds the samples at positions `par`, `par + 2`… of an `n`-sample
/// signal, `src` the others: step `k` on `dst` from the neighbours in `src`.
#[inline(always)]
fn lift<T: Wavelet>(k: usize, dst: &mut [T], src: &[T], par: usize, n: usize) {
    let (nd, ns) = (dst.len(), src.len());
    if nd == 0 || ns == 0 {
        return;
    }
    // Neighbours of dst[i] are src[i − skip] and src[i − skip + 1].
    let skip = 1 - par;
    let hi = (ns - 1 + skip).min(nd).max(skip);
    if skip < hi {
        T::step(k, &mut dst[skip..hi], &src[..hi - skip], &src[1..1 + hi - skip]);
    }
    for i in (0..skip.min(nd)).chain(hi.max(skip.min(nd))..nd) {
        let x = (par + 2 * i) as i64;
        let l = (mirror(x - 1, n as i64) as usize - skip) / 2;
        let r = (mirror(x + 1, n as i64) as usize - skip) / 2;
        if l < ns && r < ns {
            T::step(k, &mut dst[i..i + 1], &src[l..l + 1], &src[r..r + 1]);
        }
    }
}

wide! {
    /// Horizontal synthesis of one row from its low and high samples; `odd`:
    /// the row starts at an odd coordinate, with a high sample.
    fn across<T: Wavelet>(out: &mut [T], l: &mut [T], h: &mut [T], odd: bool) {
        let n = out.len();
        if n == 1 {
            if odd {
                T::half(h);
            }
            if let Some(&v) = if odd { h.first() } else { l.first() } {
                out[0] = v;
            }
            return;
        }
        T::scale(l, true);
        T::scale(h, false);
        let se = odd as usize;
        for (k, &low) in T::STEPS.iter().enumerate() {
            if low {
                lift(k, l, h, se, n);
            } else {
                lift(k, h, l, 1 - se, n);
            }
        }
        let (first, second) = if odd { (&*h, &*l) } else { (&*l, &*h) };
        for ((o, &a), &b) in out.chunks_exact_mut(2).zip(first).zip(second) {
            o[0] = a;
            o[1] = b;
        }
        if let (1, Some(&v)) = (n % 2, first.last()) {
            out[n - 1] = v;
        }
    }
}

/// A resolution to be made from the previous one and its subbands, or one
/// that is there already (`bands` empty).
#[derive(Clone, Copy)]
pub struct Level<'a, T> {
    pub x0: i32,
    pub y0: i32,
    pub w: usize,
    pub h: usize,
    pub ll: Sub<'a, T>,
    /// HL, LH and HH.
    pub bands: Option<[Sub<'a, T>; 3]>,
}

impl<'a, T: Wavelet> Level<'a, T> {
    /// The rows from row `y` on, in order.
    pub fn rows(&self, y: usize) -> Rows<'a, T> {
        let n = if self.bands.is_some() { self.w } else { 0 };
        let line = || vec![T::default(); n];
        let y = self.y0 as i64 + y as i64;
        Rows {
            level: *self,
            y,
            done: Self::pair(y) - 2 * T::LAG - 2,
            kept: [line(), line(), line(), line()],
            out: line(),
            low: line(),
            high: line(),
            halves: (Vec::with_capacity(n), Vec::with_capacity(n)),
        }
    }

    /// The (odd) position of the last row that row `y` needs.
    fn pair(y: i64) -> i64 {
        (y - 1 | 1) + T::LAG
    }

    /// The whole resolution, made on all cores.
    pub fn all(&self) -> Vec<T> {
        let mut v = vec![T::default(); self.w * self.h];
        if self.w > 0 {
            par_bands(&mut v, self.w, 32, |i0, band| {
                let mut rows = self.rows(i0);
                for row in band.chunks_exact_mut(self.w) {
                    row.copy_from_slice(rows.next_row());
                }
            });
        }
        v
    }
}

/// Makes the rows of a resolution one after the other.
pub struct Rows<'a, T> {
    level: Level<'a, T>,
    /// The row to come.
    y: i64,
    /// The high row taken in last.
    done: i64,
    /// What the vertical steps keep of the rows before.
    kept: [Vec<T>; 4],
    /// The finished high row.
    out: Vec<T>,
    low: Vec<T>,
    high: Vec<T>,
    halves: (Vec<T>, Vec<T>),
}

impl<T: Wavelet> Rows<'_, T> {
    pub fn next_row(&mut self) -> &[T] {
        let v = &self.level;
        let y = self.y;
        self.y += 1;
        let Some([hl, lh, hh]) = &v.bands else {
            return v.ll.row(y - v.ll.y0).unwrap_or(&[]);
        };
        let x0 = v.x0 as i64;
        let odd = x0 & 1 != 0;
        let nl = if odd { v.w / 2 } else { v.w.div_ceil(2) };
        let (l, h) = &mut self.halves;
        // The row at position m before the vertical steps.
        let mut line = |out: &mut [T], m: i64| {
            let y = v.y0 as i64 + mirror(m - v.y0 as i64, v.h as i64);
            let (lo, hi) = if y & 1 == 0 { (&v.ll, hl) } else { (lh, hh) };
            lo.gather(l, x0 + 1 >> 1, y >> 1, nl);
            hi.gather(h, x0 >> 1, y >> 1, v.w - nl);
            across(out, l, h, odd);
        };
        if v.h == 1 {
            line(&mut self.out, y);
            if y & 1 != 0 {
                T::half(&mut self.out);
            }
            return &self.out;
        }
        while self.done < Level::<T>::pair(y) {
            self.done += 2;
            line(&mut self.low, self.done - 1);
            line(&mut self.high, self.done);
            T::columns(&self.low, &self.high, &mut self.kept, &mut self.out);
        }
        if y & 1 == 0 {
            &self.kept[T::LOW]
        } else {
            &self.out
        }
    }
}
