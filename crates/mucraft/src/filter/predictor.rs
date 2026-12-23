//! TIFF (2) and PNG (10..15) predictors for Flate/LZW (ISO 32000-1 §7.4.4.4).

use super::FilterError;

pub fn apply_predictor(
    data: &[u8],
    predictor: i32,
    colors: usize,
    bits_per_component: usize,
    columns: usize,
) -> Result<Vec<u8>, FilterError> {
    if predictor <= 1 {
        return Ok(data.to_vec());
    }
    let colors = colors.clamp(1, 32);
    let bpc = bits_per_component.clamp(1, 16);
    let columns = columns.clamp(1, 1 << 24);
    let bits_per_pixel = colors * bpc;
    let bpp = bits_per_pixel.div_ceil(8).max(1);
    let row_len = (bits_per_pixel * columns).div_ceil(8);
    if predictor == 2 {
        return Ok(tiff(data, colors, bpc, row_len));
    }
    if predictor >= 10 {
        return Ok(png(data, bpp, row_len));
    }
    Err(FilterError(format!("unknown predictor {predictor}")))
}

/// Undoes a predictor row by row, for data that comes in pieces.
pub struct Rows {
    /// Bytes of a row as they come, and as they are without the predictor.
    stride: usize,
    row_len: usize,
    colors: usize,
    bpc: usize,
    /// The row above, with the filters of PNG.
    prev: Option<Vec<u8>>,
    /// The start of a row whose end has not come yet.
    part: Vec<u8>,
}

impl Rows {
    /// None where there is nothing to undo.
    pub fn new(predictor: i32, colors: usize, bits_per_component: usize, columns: usize) -> Option<Rows> {
        let png = predictor >= 10;
        if !png && predictor != 2 {
            return None;
        }
        let (colors, bpc) = (colors.clamp(1, 32), bits_per_component.clamp(1, 16));
        let row_len = (colors * bpc * columns.clamp(1, 1 << 24)).div_ceil(8);
        Some(Rows { stride: row_len + png as usize, row_len, colors, bpc, prev: png.then(|| vec![0; row_len]), part: Vec::new() })
    }

    /// Appends the rows that `data` completes to `out`.
    pub fn push(&mut self, mut data: &[u8], out: &mut Vec<u8>) {
        if !self.part.is_empty() {
            let (now, rest) = data.split_at((self.stride - self.part.len()).min(data.len()));
            self.part.extend_from_slice(now);
            data = rest;
            if self.part.len() < self.stride {
                return;
            }
            let part = std::mem::take(&mut self.part);
            self.row(&part, out);
        }
        let mut rows = data.chunks_exact(self.stride);
        for row in rows.by_ref() {
            self.row(row, out);
        }
        self.part.extend_from_slice(rows.remainder());
    }

    /// Appends the row that has no end.
    pub fn end(&mut self, out: &mut Vec<u8>) {
        let part = std::mem::take(&mut self.part);
        if !part.is_empty() {
            self.row(&part, out);
        }
    }

    fn row(&mut self, src: &[u8], out: &mut Vec<u8>) {
        let at = out.len();
        match &mut self.prev {
            Some(prev) => {
                out.extend_from_slice(&src[1..]);
                out.resize(at + self.row_len, 0);
                let cur = &mut out[at..];
                unfilter_row(src[0], cur, prev, (self.colors * self.bpc).div_ceil(8));
                prev.copy_from_slice(cur);
            }
            None => {
                out.extend_from_slice(src);
                tiff_rows(&mut out[at..], self.colors, self.bpc, self.row_len);
            }
        }
    }
}

fn tiff(data: &[u8], colors: usize, bpc: usize, row_len: usize) -> Vec<u8> {
    let mut out = data.to_vec();
    tiff_rows(&mut out, colors, bpc, row_len);
    out
}

fn tiff_rows(data: &mut [u8], colors: usize, bpc: usize, row_len: usize) {
    for row in data.chunks_mut(row_len) {
        match bpc {
            8 => {
                for i in colors..row.len() {
                    row[i] = row[i].wrapping_add(row[i - colors]);
                }
            }
            16 => {
                let step = colors * 2;
                let mut i = step;
                while i + 1 < row.len() {
                    let prev = u16::from_be_bytes([row[i - step], row[i - step + 1]]);
                    let cur = u16::from_be_bytes([row[i], row[i + 1]]);
                    let v = cur.wrapping_add(prev).to_be_bytes();
                    row[i] = v[0];
                    row[i + 1] = v[1];
                    i += 2;
                }
            }
            1 | 2 | 4 => {
                let mask = (1u32 << bpc) - 1;
                let nsamples = row.len() * 8 / bpc;
                let get = |r: &[u8], k: usize| -> u32 {
                    let bit = k * bpc;
                    ((r[bit / 8] as u32) >> (8 - bpc - bit % 8)) & mask
                };
                for k in colors..nsamples {
                    let v = (get(row, k) + get(row, k - colors)) & mask;
                    let bit = k * bpc;
                    let shift = 8 - bpc - bit % 8;
                    let b = &mut row[bit / 8];
                    *b = (*b & !((mask as u8) << shift)) | ((v as u8) << shift);
                }
            }
            _ => {}
        }
    }
}

/// Undoes the PNG filters of rows of `row_len` bytes, each after its filter
/// type; a missing end reads as zeros.
pub(crate) fn png(data: &[u8], bpp: usize, row_len: usize) -> Vec<u8> {
    let stride = row_len + 1;
    let rows = data.len().div_ceil(stride);
    let mut out = vec![0u8; rows * row_len];
    let zero = vec![0u8; row_len];
    for (r, src) in data.chunks(stride).enumerate() {
        let (done, rest) = out.split_at_mut(r * row_len);
        let prev = if r == 0 { &zero[..] } else { &done[(r - 1) * row_len..] };
        let cur = &mut rest[..row_len];
        cur[..src.len() - 1].copy_from_slice(&src[1..]);
        unfilter_row(src[0], cur, prev, bpp);
    }
    out
}

/// Undoes one row's PNG filter in place; `prev` is the row above.
pub(crate) fn unfilter_row(filter: u8, cur: &mut [u8], prev: &[u8], bpp: usize) {
    if filter == 2 {
        for (x, &b) in cur.iter_mut().zip(prev) {
            *x = x.wrapping_add(b);
        }
        return;
    }
    match bpp {
        1 => unfilter_n::<1>(filter, cur, prev),
        2 => unfilter_n::<2>(filter, cur, prev),
        #[cfg(target_arch = "x86_64")]
        3 if filter == 4 && cur.len() % 3 == 0 => paeth_sse2::<3>(cur, prev),
        #[cfg(target_arch = "x86_64")]
        4 if filter == 4 && cur.len() % 4 == 0 => paeth_sse2::<4>(cur, prev),
        3 => unfilter_n::<3>(filter, cur, prev),
        4 => unfilter_n::<4>(filter, cur, prev),
        6 => unfilter_n::<6>(filter, cur, prev),
        8 => unfilter_n::<8>(filter, cur, prev),
        _ => {
            for i in 0..cur.len() {
                let (a, c) = if i >= bpp { (cur[i - bpp], prev[i - bpp]) } else { (0, 0) };
                cur[i] = cur[i].wrapping_add(predict(filter, a, prev[i], c));
            }
        }
    }
}

#[inline(always)]
fn predict(filter: u8, a: u8, b: u8, c: u8) -> u8 {
    match filter {
        1 => a,
        2 => b,
        3 => ((a as u16 + b as u16) / 2) as u8,
        4 => {
            let (x, y, z) = (a as i16, b as i16, c as i16);
            let (pa, pb, pc) = ((y - z).abs(), (x - z).abs(), (x + y - 2 * z).abs());
            let bc = if pb <= pc { b } else { c };
            if pa <= pb.min(pc) { a } else { bc }
        }
        _ => 0,
    }
}

fn unfilter_n<const N: usize>(filter: u8, cur: &mut [u8], prev: &[u8]) {
    #[inline(always)]
    fn go<const N: usize>(filter: u8, cur: &mut [u8], prev: &[u8]) {
        let (mut a, mut c) = ([0u8; N], [0u8; N]);
        let mut rows = cur.chunks_exact_mut(N).zip(prev.chunks_exact(N));
        for (x, b) in rows.by_ref() {
            for k in 0..N {
                a[k] = x[k].wrapping_add(predict(filter, a[k], b[k], c[k]));
                x[k] = a[k];
                c[k] = b[k];
            }
        }
        let n = cur.len() / N * N;
        for i in n..cur.len() {
            cur[i] = cur[i].wrapping_add(predict(filter, a[i - n], prev[i], c[i - n]));
        }
    }
    match filter {
        1 => go::<N>(1, cur, prev),
        3 => go::<N>(3, cur, prev),
        4 => go::<N>(4, cur, prev),
        _ => {}
    }
}

/// Paeth for rows of whole pixels of 3 or 4 bytes, a pixel at a time.
#[cfg(target_arch = "x86_64")]
fn paeth_sse2<const N: usize>(cur: &mut [u8], prev: &[u8]) {
    use std::arch::x86_64::*;
    let load = |s: &[u8]| i32::from_le_bytes([s[0], s[1], s[2], if N == 4 { s[3] } else { 0 }]);
    // SAFETY: SSE2 is part of x86-64; no memory is accessed here.
    unsafe {
        let zero = _mm_setzero_si128();
        let (mut a, mut c) = (zero, zero);
        let abs = |v: __m128i| _mm_max_epi16(v, _mm_sub_epi16(_mm_setzero_si128(), v));
        let pick = |m: __m128i, x: __m128i, y: __m128i| _mm_or_si128(_mm_and_si128(m, x), _mm_andnot_si128(m, y));
        for (x, b) in cur.chunks_exact_mut(N).zip(prev.chunks_exact(N)) {
            let b = _mm_unpacklo_epi8(_mm_cvtsi32_si128(load(b)), zero);
            let (da, db) = (_mm_sub_epi16(b, c), _mm_sub_epi16(a, c));
            let (pa, pb, pc) = (abs(da), abs(db), abs(_mm_add_epi16(da, db)));
            let least = _mm_min_epi16(pa, _mm_min_epi16(pb, pc));
            let p = pick(_mm_cmpeq_epi16(least, pa), a, pick(_mm_cmpeq_epi16(least, pb), b, c));
            let v = _mm_add_epi8(_mm_unpacklo_epi8(_mm_cvtsi32_si128(load(x)), zero), p);
            let px = _mm_cvtsi128_si32(_mm_packus_epi16(v, v)).to_le_bytes();
            for k in 0..N {
                x[k] = px[k];
            }
            (a, c) = (v, b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_up_and_sub() {
        // 2 rows of 3 bytes, filters: Sub, Up
        let data = [1, 1, 1, 1, 2, 0, 1, 2];
        let out = apply_predictor(&data, 12, 1, 8, 3).unwrap();
        assert_eq!(out, vec![1, 2, 3, 1, 3, 5]);
    }

    #[test]
    fn rows_that_come_in_pieces() {
        let mut x = 5u32;
        for (predictor, colors, bpc, columns) in [(2, 3, 8, 31), (2, 1, 4, 9), (2, 4, 16, 5), (12, 3, 8, 31), (15, 1, 2, 13), (10, 1, 16, 1)] {
            let stride = (colors * bpc * columns as usize).div_ceil(8) + (predictor >= 10) as usize;
            let data: Vec<u8> = (0..stride * 9 - 1)
                .map(|i| {
                    x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    if predictor >= 10 && i % stride == 0 { (i / stride % 5) as u8 } else { (x >> 16) as u8 }
                })
                .collect();
            let want = apply_predictor(&data, predictor, colors, bpc, columns).unwrap();
            for piece in [1, 2, 7, stride, stride + 1, 1000] {
                let mut rows = Rows::new(predictor, colors, bpc, columns).unwrap();
                let mut out = Vec::new();
                data.chunks(piece).for_each(|d| rows.push(d, &mut out));
                rows.end(&mut out);
                assert_eq!(out, want, "predictor {predictor}, pieces of {piece}");
            }
        }
        assert!(Rows::new(1, 3, 8, 10).is_none());
    }

    #[test]
    fn png_all_filters_and_pixel_sizes() {
        let mut x = 7u32;
        for bpp in [1, 2, 3, 4, 5, 6, 8] {
            for row_len in [bpp * 13, bpp * 4 + bpp / 2] {
                let data: Vec<u8> = (0..(row_len + 1) * 11 - 3)
                    .map(|i| {
                        x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                        if i % (row_len + 1) == 0 { (i / (row_len + 1) % 6) as u8 } else { (x >> 16) as u8 }
                    })
                    .collect();
                // Straight from the specification.
                let mut want = vec![0u8; row_len * 11];
                for r in 0..11 {
                    for i in 0..row_len {
                        let at = |r: usize, i: usize| want[r * row_len + i] as i32;
                        let a = if i >= bpp { at(r, i - bpp) } else { 0 };
                        let b = if r > 0 { at(r - 1, i) } else { 0 };
                        let c = if r > 0 && i >= bpp { at(r - 1, i - bpp) } else { 0 };
                        let p = a + b - c;
                        let pred = match data[r * (row_len + 1)] {
                            1 => a,
                            2 => b,
                            3 => (a + b) / 2,
                            4 if (p - a).abs() <= (p - b).abs() && (p - a).abs() <= (p - c).abs() => a,
                            4 if (p - b).abs() <= (p - c).abs() => b,
                            4 => c,
                            _ => 0,
                        };
                        let v = data.get(r * (row_len + 1) + 1 + i).copied().unwrap_or(0) as i32;
                        want[r * row_len + i] = (v + pred) as u8;
                    }
                }
                assert!(png(&data, bpp, row_len) == want, "bpp {bpp} row {row_len}");
            }
        }
    }

    #[test]
    fn tiff_8bit() {
        let out = apply_predictor(&[10, 1, 1, 5, 5, 5], 2, 1, 8, 3).unwrap();
        assert_eq!(out, vec![10, 11, 12, 5, 10, 15]);
    }
}
