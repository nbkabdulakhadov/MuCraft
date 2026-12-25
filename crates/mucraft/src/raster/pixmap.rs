//! Pixel buffers and compositing.
//!
//! Formats: `n = 3, alpha = false` (opaque RGB), `n = 4, alpha = true`
//! (premultiplied RGBA) and `n = 1, alpha = true` (alpha-only mask).

use crate::geom::IRect;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl BlendMode {
    pub fn from_name(n: &[u8]) -> BlendMode {
        match n {
            b"Multiply" => BlendMode::Multiply,
            b"Screen" => BlendMode::Screen,
            b"Overlay" => BlendMode::Overlay,
            b"Darken" => BlendMode::Darken,
            b"Lighten" => BlendMode::Lighten,
            b"ColorDodge" => BlendMode::ColorDodge,
            b"ColorBurn" => BlendMode::ColorBurn,
            b"HardLight" => BlendMode::HardLight,
            b"SoftLight" => BlendMode::SoftLight,
            b"Difference" => BlendMode::Difference,
            b"Exclusion" => BlendMode::Exclusion,
            b"Hue" => BlendMode::Hue,
            b"Saturation" => BlendMode::Saturation,
            b"Color" => BlendMode::Color,
            b"Luminosity" => BlendMode::Luminosity,
            _ => BlendMode::Normal,
        }
    }
}

#[derive(Clone)]
pub struct Pixmap {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub n: usize,
    pub alpha: bool,
    pub data: Vec<u8>,
}

impl std::fmt::Debug for Pixmap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Pixmap({}x{}+{}+{} n={} alpha={})", self.w, self.h, self.x, self.y, self.n, self.alpha)
    }
}

/// x*a/255 with rounding, for x, a in 0..=255.
#[inline(always)]
pub fn mul255(x: u32, a: u32) -> u32 {
    let t = x * a + 128;
    (t + (t >> 8)) >> 8
}

/// Whether some byte is not zero.
fn any(row: &[u8]) -> bool {
    let (whole, rest) = row.as_chunks::<32>();
    whole.iter().any(|c| c.as_chunks::<8>().0.iter().fold(0, |v, b| v | u64::from_ne_bytes(*b)) != 0) || rest.iter().any(|&b| b != 0)
}

impl Pixmap {
    pub fn new(rect: IRect, n: usize, alpha: bool) -> Pixmap {
        let w = rect.width();
        let h = rect.height();
        Pixmap { x: rect.x0, y: rect.y0, w, h, n, alpha, data: vec![0; w as usize * h as usize * n] }
    }

    /// New pixmap with every byte set to `v` (single pass).
    pub fn filled(rect: IRect, n: usize, alpha: bool, v: u8) -> Pixmap {
        let w = rect.width();
        let h = rect.height();
        Pixmap { x: rect.x0, y: rect.y0, w, h, n, alpha, data: vec![v; w as usize * h as usize * n] }
    }

    /// [`filled`](Self::filled) in memory that is already allocated (a
    /// finished pixmap's `data`): fresh pages of memory cost more than
    /// drawing a simple page does.
    pub fn filled_in(mut buf: Vec<u8>, rect: IRect, n: usize, alpha: bool, v: u8) -> Pixmap {
        let w = rect.width();
        let h = rect.height();
        let len = w as usize * h as usize * n;
        if buf.capacity() < len {
            return Pixmap::filled(rect, n, alpha, v);
        }
        buf.clear();
        buf.resize(len, v);
        Pixmap { x: rect.x0, y: rect.y0, w, h, n, alpha, data: buf }
    }

    pub fn rect(&self) -> IRect {
        IRect::new(self.x, self.y, self.x + self.w, self.y + self.h)
    }

    #[inline]
    pub fn stride(&self) -> usize {
        self.w as usize * self.n
    }

    pub fn clear(&mut self, v: u8) {
        self.data.fill(v);
    }

    /// Row slice for device row `y` starting at device column `x`.
    #[inline]
    pub fn row_mut(&mut self, y: i32, x: i32) -> &mut [u8] {
        let s = self.stride();
        let off = (y - self.y) as usize * s + (x - self.x) as usize * self.n;
        let end = (y - self.y + 1) as usize * s;
        &mut self.data[off..end]
    }

    /// The smallest box, from the corner of the pixmap, of the pixels that
    /// are not clear; those have four bytes.
    pub fn painted(&self) -> IRect {
        let (w, mut to) = (self.w.max(1) as usize, IRect::EMPTY);
        for (y, row) in self.data.chunks_exact(w * 4).enumerate() {
            if !any(row) {
                continue;
            }
            let on = |p: &[u8]| p[3] != 0;
            let (Some(x0), Some(x1)) = (row.chunks_exact(4).position(on), row.chunks_exact(4).rposition(on)) else { continue };
            let line = IRect::new(x0 as i32, y as i32, x1 as i32 + 1, y as i32 + 1);
            to = if to.is_empty() { line } else { to.union(&line) };
        }
        to
    }

    #[inline]
    pub fn row(&self, y: i32, x: i32) -> &[u8] {
        let s = self.stride();
        let off = (y - self.y) as usize * s + (x - self.x) as usize * self.n;
        let end = (y - self.y + 1) as usize * s;
        &self.data[off..end]
    }

    /// Converts to tightly packed RGB (compositing over white if alpha).
    pub fn to_rgb(&self) -> Vec<u8> {
        match (self.n, self.alpha) {
            (3, false) => self.data.clone(),
            (4, true) => {
                let mut out = Vec::with_capacity(self.w as usize * self.h as usize * 3);
                for px in self.data.chunks_exact(4) {
                    let ia = 255 - px[3] as u32;
                    out.push((px[0] as u32 + ia).min(255) as u8);
                    out.push((px[1] as u32 + ia).min(255) as u8);
                    out.push((px[2] as u32 + ia).min(255) as u8);
                }
                out
            }
            (1, _) => self.data.iter().flat_map(|&v| [v, v, v]).collect(),
            _ => self.data.clone(),
        }
    }

    /// Un-premultiplied RGBA.
    pub fn to_rgba(&self) -> Vec<u8> {
        match (self.n, self.alpha) {
            (4, true) => {
                let mut out = self.data.clone();
                for px in out.chunks_exact_mut(4) {
                    let a = px[3] as u32;
                    if a != 0 && a != 255 {
                        for c in &mut px[..3] {
                            *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                        }
                    }
                }
                out
            }
            (3, false) => self.data.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
            _ => self.to_rgb().chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        }
    }

    pub fn to_gray(&self) -> Vec<u8> {
        self.to_rgb()
            .chunks_exact(3)
            .map(|p| ((p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29 + 128) >> 8) as u8)
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Span painting

/// Fills `count` pixels of an `n`-channel row with an opaque colour.
#[inline]
pub fn fill_opaque(row: &mut [u8], n: usize, count: usize, color: [u8; 3]) {
    let len = (count * n).min(row.len());
    let row = &mut row[..len];
    match n {
        3 => {
            if color[0] == color[1] && color[1] == color[2] {
                row.fill(color[0]);
            } else {
                for p in row.chunks_exact_mut(3) {
                    p.copy_from_slice(&color);
                }
            }
        }
        4 => {
            let px = [color[0], color[1], color[2], 255];
            for p in row.chunks_exact_mut(4) {
                p.copy_from_slice(&px);
            }
        }
        1 => row.fill(255),
        _ => {}
    }
}

/// Paints a solid colour through `cov` (coverage per pixel, starting at
/// device column `x`) and an optional mask row (same start column).
/// `color` is straight RGB, `alpha` 0..=255.
#[inline]
pub fn paint_solid_span(
    dst: &mut Pixmap,
    y: i32,
    x: i32,
    cov: &[u8],
    mask: Option<&[u8]>,
    color: [u8; 3],
    alpha: u8,
    blend: BlendMode,
) {
    let n = dst.n;
    let alpha_dst = dst.alpha;
    let row = dst.row_mut(y, x);
    let ca = alpha as u32;
    let len = cov.len().min(row.len() / n);
    if blend != BlendMode::Normal {
        for i in 0..len {
            let mut a = mul255(cov[i] as u32, ca);
            if let Some(m) = mask {
                a = mul255(a, m[i] as u32);
            }
            if a == 0 {
                continue;
            }
            blend_pixel(&mut row[i * n..i * n + n], n, alpha_dst, color, a, blend);
        }
        return;
    }
    let (r, g, b) = (color[0] as u32, color[1] as u32, color[2] as u32);
    match (n, alpha_dst) {
        (3, false) => {
            let done = if ca == 255 && mask.is_none() && len >= 8 { wide::rows(row, 0, cov, 0, len & !7, 1, color) } else { false };
            for i in if done { len & !7 } else { 0 }..len {
                let mut a = cov[i] as u32;
                if a == 0 {
                    continue;
                }
                if ca != 255 {
                    a = mul255(a, ca);
                }
                if let Some(m) = mask {
                    a = mul255(a, m[i] as u32);
                }
                let p = &mut row[i * 3..i * 3 + 3];
                if a == 255 {
                    p[0] = r as u8;
                    p[1] = g as u8;
                    p[2] = b as u8;
                } else if a != 0 {
                    let ia = 255 - a;
                    p[0] = (mul255(r, a) + mul255(p[0] as u32, ia)) as u8;
                    p[1] = (mul255(g, a) + mul255(p[1] as u32, ia)) as u8;
                    p[2] = (mul255(b, a) + mul255(p[2] as u32, ia)) as u8;
                }
            }
        }
        (4, true) => {
            for i in 0..len {
                let mut a = cov[i] as u32;
                if a == 0 {
                    continue;
                }
                if ca != 255 {
                    a = mul255(a, ca);
                }
                if let Some(m) = mask {
                    a = mul255(a, m[i] as u32);
                }
                let p = &mut row[i * 4..i * 4 + 4];
                if a == 255 {
                    p[0] = r as u8;
                    p[1] = g as u8;
                    p[2] = b as u8;
                    p[3] = 255;
                } else if a != 0 {
                    let ia = 255 - a;
                    p[0] = (mul255(r, a) + mul255(p[0] as u32, ia)) as u8;
                    p[1] = (mul255(g, a) + mul255(p[1] as u32, ia)) as u8;
                    p[2] = (mul255(b, a) + mul255(p[2] as u32, ia)) as u8;
                    p[3] = (a + mul255(p[3] as u32, ia)) as u8;
                }
            }
        }
        (1, true) => {
            for i in 0..len {
                let mut a = cov[i] as u32;
                if ca != 255 {
                    a = mul255(a, ca);
                }
                if let Some(m) = mask {
                    a = mul255(a, m[i] as u32);
                }
                let p = &mut row[i];
                *p = (a + mul255(*p as u32, 255 - a)) as u8;
            }
        }
        _ => {}
    }
}

/// Paints an opaque colour through a bitmap of coverage (rows `w` apart in
/// `cov`, which goes on for at least 8 bytes after the last one) at a place
/// inside an RGB pixmap. Returns `false` when there is no fast way to.
pub fn paint_bitmap(dst: &mut Pixmap, area: IRect, cov: &[u8], w: usize, color: [u8; 3]) -> bool {
    if dst.n != 3 || dst.alpha || area.is_empty() {
        return false;
    }
    let stride = dst.stride();
    let at = (area.y0 - dst.y) as usize * stride + (area.x0 - dst.x) as usize * 3;
    wide::rows(&mut dst.data[at..], stride, cov, w, area.width() as usize, area.height() as usize, color)
}

/// Blending of RGB rows eight pixels at a time.
mod wide {
    #[cfg(not(target_arch = "x86_64"))]
    pub fn rows(_: &mut [u8], _: usize, _: &[u8], _: usize, _: usize, _: usize, _: [u8; 3]) -> bool {
        false
    }

    /// Paints `h` rows of `w` pixels through `cov`, if the processor can and
    /// both slices go on long enough: 32 bytes are read and written (the
    /// last 8 unchanged) for every 8 pixels begun, and 8 bytes of `cov`.
    #[cfg(target_arch = "x86_64")]
    #[inline]
    pub fn rows(dst: &mut [u8], stride: usize, cov: &[u8], cstride: usize, w: usize, h: usize, color: [u8; 3]) -> bool {
        if w == 0 || h == 0 {
            return true;
        }
        let last = (w - 1) / 8;
        if (h - 1) * stride + last * 24 + 32 > dst.len() || (h - 1) * cstride + last * 8 + 8 > cov.len() || !std::arch::is_x86_feature_detected!("avx2") {
            return false;
        }
        // SAFETY: the processor has AVX2, and every access is inside the
        // slices as just checked.
        unsafe { rows_avx2(dst.as_mut_ptr(), stride, cov.as_ptr(), cstride, w, h, color) };
        true
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    unsafe fn rows_avx2(dst: *mut u8, stride: usize, cov: *const u8, cstride: usize, w: usize, h: usize, color: [u8; 3]) {
        use std::arch::x86_64::*;
        let mut rgb = [0u8; 32];
        for (i, v) in rgb[..24].iter_mut().enumerate() {
            *v = color[i % 3];
        }
        unsafe {
            let zero = _mm256_setzero_si256();
            let rgb = _mm256_loadu_si256(rgb.as_ptr() as *const __m256i);
            let (c0, c1) = (_mm256_unpacklo_epi8(rgb, zero), _mm256_unpackhi_epi8(rgb, zero));
            // Each coverage byte three times, none in the last eight.
            let each = _mm256_setr_epi8(0, 0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 5, 5, 6, 6, 6, 7, 7, 7, -1, -1, -1, -1, -1, -1, -1, -1);
            let (half, full) = (_mm256_set1_epi16(128), _mm256_set1_epi16(255));
            // x · a / 255, rounded, as mul255() does.
            let mul = |x: __m256i, a: __m256i| {
                let t = _mm256_add_epi16(_mm256_mullo_epi16(x, a), half);
                _mm256_srli_epi16::<8>(_mm256_add_epi16(t, _mm256_srli_epi16::<8>(t)))
            };
            for y in 0..h {
                let (d, c) = (dst.add(y * stride), cov.add(y * cstride));
                let mut x = 0;
                while x < w {
                    let mut a = (c.add(x) as *const u64).read_unaligned();
                    if w - x < 8 {
                        a &= (1 << (8 * (w - x))) - 1;
                    }
                    if a != 0 {
                        let a = _mm256_shuffle_epi8(_mm256_set1_epi64x(a as i64), each);
                        let p = d.add(3 * x) as *mut __m256i;
                        let v = _mm256_loadu_si256(p);
                        let (a0, a1) = (_mm256_unpacklo_epi8(a, zero), _mm256_unpackhi_epi8(a, zero));
                        let (v0, v1) = (_mm256_unpacklo_epi8(v, zero), _mm256_unpackhi_epi8(v, zero));
                        let r0 = _mm256_add_epi16(mul(c0, a0), mul(v0, _mm256_sub_epi16(full, a0)));
                        let r1 = _mm256_add_epi16(mul(c1, a1), mul(v1, _mm256_sub_epi16(full, a1)));
                        _mm256_storeu_si256(p, _mm256_packus_epi16(r0, r1));
                    }
                    x += 8;
                }
            }
        }
    }
}

/// Paints premultiplied RGBA over pixels of `n` (3 or 4) bytes, eight at a
/// time while there is room to read whole vectors; how many.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn over_avx2(row: &mut [u8], n: usize, src: &[u8], mask: Option<&[u8]>, alpha: u8) -> usize {
    use std::arch::x86_64::*;
    let mut count = (src.len() / 4).min(row.len().saturating_sub(if n == 3 { 4 } else { 0 }) / n);
    if let Some(m) = mask {
        count = count.min(m.len());
    }
    count &= !7;
    unsafe {
        let zero = _mm256_setzero_si256();
        let (half, ones) = (_mm256_set1_epi16(128), _mm256_set1_epi8(-1));
        let four = _mm256_setr_epi8(0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 6, 6, 7, 7, 7, 7);
        let alphas = _mm256_broadcastsi128_si256(_mm_setr_epi8(3, 3, 3, 3, 7, 7, 7, 7, 11, 11, 11, 11, 15, 15, 15, 15));
        let spread = _mm256_broadcastsi128_si256(_mm_setr_epi8(0, 1, 2, -1, 3, 4, 5, -1, 6, 7, 8, -1, 9, 10, 11, -1));
        let pack = _mm256_broadcastsi128_si256(_mm_setr_epi8(0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, -1, -1, -1, -1));
        // x · a / 255, rounded, as mul255() does, of bytes.
        let mul = |x: __m256i, a: __m256i| {
            let one = |x, a| {
                let t = _mm256_add_epi16(_mm256_mullo_epi16(x, a), half);
                _mm256_srli_epi16::<8>(_mm256_add_epi16(t, _mm256_srli_epi16::<8>(t)))
            };
            _mm256_packus_epi16(
                one(_mm256_unpacklo_epi8(x, zero), _mm256_unpacklo_epi8(a, zero)),
                one(_mm256_unpackhi_epi8(x, zero), _mm256_unpackhi_epi8(a, zero)),
            )
        };
        let all = _mm256_set1_epi8(alpha as i8);
        for i in (0..count).step_by(8) {
            let mut s = _mm256_loadu_si256(src.as_ptr().add(i * 4) as *const __m256i);
            if let Some(m) = mask {
                let m = _mm_loadl_epi64(m.as_ptr().add(i) as *const __m128i);
                match _mm_cvtsi128_si64(m) {
                    0 => continue,
                    -1 if alpha == 255 => {}
                    _ => s = mul(s, mul(all, _mm256_shuffle_epi8(_mm256_broadcastq_epi64(m), four))),
                }
            } else if alpha < 255 {
                s = mul(s, all);
            }
            let a = _mm256_shuffle_epi8(s, alphas);
            if _mm256_testz_si256(a, a) == 1 {
                continue;
            }
            let p = row.as_mut_ptr().add(i * n);
            let opaque = _mm256_testc_si256(a, ones) == 1;
            if n == 4 {
                if !opaque {
                    let d = _mm256_loadu_si256(p as *const __m256i);
                    s = _mm256_adds_epu8(s, mul(d, _mm256_xor_si256(a, ones)));
                }
                _mm256_storeu_si256(p as *mut __m256i, s);
                continue;
            }
            if !opaque {
                let d = _mm256_shuffle_epi8(_mm256_loadu2_m128i(p.add(12) as *const __m128i, p as *const __m128i), spread);
                s = _mm256_adds_epu8(s, mul(d, _mm256_xor_si256(a, ones)));
            }
            let v = _mm256_shuffle_epi8(s, pack);
            // The four bytes too many are written over by the other half.
            _mm_storeu_si128(p as *mut __m128i, _mm256_castsi256_si128(v));
            let v = _mm256_extracti128_si256::<1>(v);
            _mm_storel_epi64(p.add(12) as *mut __m128i, v);
            (p.add(20) as *mut i32).write_unaligned(_mm_extract_epi32::<2>(v));
        }
    }
    count
}

/// Gray levels as colours of `n` bytes, three or (with a fourth of 255)
/// four.
pub fn gray_as_rgb(gray: &[u8], out: &mut [u8], n: usize) {
    let mut done = 0;
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("ssse3") {
        #[target_feature(enable = "ssse3")]
        unsafe fn wide(gray: &[u8], out: &mut [u8], n: usize) -> usize {
            use std::arch::x86_64::*;
            // Four pixels at a time, for which sixteen bytes are written.
            let count = gray.len().min(out.len().saturating_sub(16 - 4 * n) / n) & !3;
            unsafe {
                let (each, full) = if n == 3 {
                    (_mm_setr_epi8(0, 0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 3, -1, -1, -1, -1), _mm_setzero_si128())
                } else {
                    (_mm_setr_epi8(0, 0, 0, -1, 1, 1, 1, -1, 2, 2, 2, -1, 3, 3, 3, -1), _mm_set1_epi32(0xFF << 24))
                };
                for i in (0..count).step_by(4) {
                    let v = _mm_cvtsi32_si128((gray.as_ptr().add(i) as *const i32).read_unaligned());
                    _mm_storeu_si128(out.as_mut_ptr().add(i * n) as *mut __m128i, _mm_or_si128(_mm_shuffle_epi8(v, each), full));
                }
            }
            count
        }
        if n == 3 || n == 4 {
            // SAFETY: the processor has SSSE3.
            done = unsafe { wide(gray, out, n) };
        }
    }
    for (o, &v) in out.chunks_exact_mut(n).zip(gray).skip(done) {
        o.copy_from_slice(&[v, v, v, 255][..n]);
    }
}

/// Opaque pixels of three bytes as pixels of four.
pub fn with_opaque(rgb: &[u8], out: &mut [u8]) {
    let mut done = 0;
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("ssse3") {
        #[target_feature(enable = "ssse3")]
        unsafe fn wide(rgb: &[u8], out: &mut [u8]) -> usize {
            use std::arch::x86_64::*;
            let count = (rgb.len().saturating_sub(4) / 3).min(out.len() / 4) & !3;
            unsafe {
                let spread = _mm_setr_epi8(0, 1, 2, -1, 3, 4, 5, -1, 6, 7, 8, -1, 9, 10, 11, -1);
                let full = _mm_set1_epi32(0xFF << 24);
                for i in (0..count).step_by(4) {
                    let v = _mm_loadu_si128(rgb.as_ptr().add(i * 3) as *const __m128i);
                    _mm_storeu_si128(out.as_mut_ptr().add(i * 4) as *mut __m128i, _mm_or_si128(_mm_shuffle_epi8(v, spread), full));
                }
            }
            count
        }
        // SAFETY: the processor has SSSE3.
        done = unsafe { wide(rgb, out) };
    }
    for (o, p) in out.chunks_exact_mut(4).zip(rgb.chunks_exact(3)).skip(done) {
        o.copy_from_slice(&[p[0], p[1], p[2], 255]);
    }
}

/// Paints premultiplied RGBA source pixels (`src`, 4 bytes per pixel)
/// with optional coverage and mask rows and a constant alpha.
pub fn paint_rgba_span(
    dst: &mut Pixmap,
    y: i32,
    x: i32,
    src: &[u8],
    cov: Option<&[u8]>,
    mask: Option<&[u8]>,
    alpha: u8,
    blend: BlendMode,
) {
    let n = dst.n;
    let alpha_dst = dst.alpha;
    let row = dst.row_mut(y, x);
    let len = (src.len() / 4).min(row.len() / n);
    let ca = alpha as u32;
    let mut done = 0;
    #[cfg(target_arch = "x86_64")]
    if blend == BlendMode::Normal && cov.is_none() && (n == 3 || n == 4) && std::arch::is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has AVX2.
        done = unsafe { over_avx2(row, n, &src[..len * 4], mask, alpha) };
    }
    for i in done..len {
        let s = &src[i * 4..i * 4 + 4];
        let mut k = ca;
        if let Some(c) = cov {
            k = mul255(k, c[i] as u32);
        }
        if let Some(m) = mask {
            k = mul255(k, m[i] as u32);
        }
        let sa = mul255(s[3] as u32, k);
        if sa == 0 {
            continue;
        }
        let p = &mut row[i * n..i * n + n];
        if blend != BlendMode::Normal && n >= 3 {
            // Un-premultiply source colour for blending.
            let a0 = s[3] as u32;
            let un = |c: u8| -> u8 { ((c as u32 * 255 + a0 / 2) / a0.max(1)).min(255) as u8 };
            blend_pixel(p, n, alpha_dst, [un(s[0]), un(s[1]), un(s[2])], sa, blend);
            continue;
        }
        let sr = mul255(s[0] as u32, k);
        let sg = mul255(s[1] as u32, k);
        let sb = mul255(s[2] as u32, k);
        let ia = 255 - sa;
        match n {
            3 => {
                p[0] = (sr + mul255(p[0] as u32, ia)).min(255) as u8;
                p[1] = (sg + mul255(p[1] as u32, ia)).min(255) as u8;
                p[2] = (sb + mul255(p[2] as u32, ia)).min(255) as u8;
            }
            4 => {
                p[0] = (sr + mul255(p[0] as u32, ia)).min(255) as u8;
                p[1] = (sg + mul255(p[1] as u32, ia)).min(255) as u8;
                p[2] = (sb + mul255(p[2] as u32, ia)).min(255) as u8;
                p[3] = (sa + mul255(p[3] as u32, ia)).min(255) as u8;
            }
            1 => {
                p[0] = (sa + mul255(p[0] as u32, ia)).min(255) as u8;
            }
            _ => {}
        }
    }
}

#[inline]
fn blend_channel(mode: BlendMode, b: f32, s: f32) -> f32 {
    match mode {
        BlendMode::Normal => s,
        BlendMode::Multiply => b * s,
        BlendMode::Screen => b + s - b * s,
        BlendMode::Overlay => blend_channel(BlendMode::HardLight, s, b),
        BlendMode::Darken => b.min(s),
        BlendMode::Lighten => b.max(s),
        BlendMode::ColorDodge => {
            if b == 0.0 {
                0.0
            } else if s >= 1.0 {
                1.0
            } else {
                (b / (1.0 - s)).min(1.0)
            }
        }
        BlendMode::ColorBurn => {
            if b >= 1.0 {
                1.0
            } else if s <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - b) / s).min(1.0)
            }
        }
        BlendMode::HardLight => {
            if s <= 0.5 {
                b * 2.0 * s
            } else {
                let t = 2.0 * s - 1.0;
                b + t - b * t
            }
        }
        BlendMode::SoftLight => {
            if s <= 0.5 {
                b - (1.0 - 2.0 * s) * b * (1.0 - b)
            } else {
                let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
                b + (2.0 * s - 1.0) * (d - b)
            }
        }
        BlendMode::Difference => (b - s).abs(),
        BlendMode::Exclusion => b + s - 2.0 * b * s,
        _ => s,
    }
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn clip_color(c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    let mut o = c;
    if n < 0.0 {
        for v in o.iter_mut() {
            *v = l + (*v - l) * l / (l - n).max(1e-9);
        }
    }
    if x > 1.0 {
        for v in o.iter_mut() {
            *v = l + (*v - l) * (1.0 - l) / (x - l).max(1e-9);
        }
    }
    o
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color([c[0] + d, c[1] + d, c[2] + d])
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let mx = c[0].max(c[1]).max(c[2]);
    let mn = c[0].min(c[1]).min(c[2]);
    if mx - mn <= 1e-9 {
        return [0.0; 3];
    }
    let mut o = [0f32; 3];
    for i in 0..3 {
        o[i] = (c[i] - mn) * s / (mx - mn);
    }
    o
}

/// Blends straight source colour `s` with coverage-alpha `a` into one pixel.
fn blend_pixel(p: &mut [u8], n: usize, alpha_dst: bool, s: [u8; 3], a: u32, mode: BlendMode) {
    if n < 3 {
        let pa = p[0] as u32;
        p[0] = (a + mul255(pa, 255 - a)) as u8;
        return;
    }
    let ab = if alpha_dst { p[3] as f32 / 255.0 } else { 1.0 };
    // Backdrop (straight colour).
    let cb = if alpha_dst {
        if p[3] == 0 {
            [0.0; 3]
        } else {
            [p[0] as f32 / 255.0 / ab, p[1] as f32 / 255.0 / ab, p[2] as f32 / 255.0 / ab]
        }
    } else {
        [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0]
    };
    let cs = [s[0] as f32 / 255.0, s[1] as f32 / 255.0, s[2] as f32 / 255.0];
    let bl = match mode {
        BlendMode::Hue => set_lum(set_sat(cs, sat(cb)), lum(cb)),
        BlendMode::Saturation => set_lum(set_sat(cb, sat(cs)), lum(cb)),
        BlendMode::Color => set_lum(cs, lum(cb)),
        BlendMode::Luminosity => set_lum(cb, lum(cs)),
        m => [blend_channel(m, cb[0], cs[0]), blend_channel(m, cb[1], cs[1]), blend_channel(m, cb[2], cs[2])],
    };
    let sa = a as f32 / 255.0;
    // Source colour mixed with blend result according to backdrop alpha.
    let mixed = [
        (1.0 - ab) * cs[0] + ab * bl[0],
        (1.0 - ab) * cs[1] + ab * bl[1],
        (1.0 - ab) * cs[2] + ab * bl[2],
    ];
    if alpha_dst {
        let ao = sa + ab * (1.0 - sa);
        for i in 0..3 {
            let v = sa * mixed[i] + (1.0 - sa) * ab * cb[i];
            p[i] = (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
        p[3] = (ao.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    } else {
        for i in 0..3 {
            let v = sa * mixed[i] + (1.0 - sa) * cb[i];
            p[i] = (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
    }
}

/// Composites `src` (premultiplied RGBA or alpha mask) onto `dst` within
/// their intersection, with constant alpha, optional mask pixmap and blend.
pub fn composite(dst: &mut Pixmap, src: &Pixmap, alpha: u8, mask: Option<&Pixmap>, blend: BlendMode) {
    let r = dst.rect().intersect(&src.rect());
    if r.is_empty() {
        return;
    }
    let w = r.width() as usize;
    let mut mrow = vec![255u8; w];
    for y in r.y0..r.y1 {
        let mask_row = match mask {
            Some(m) => {
                mrow.fill(0);
                if y >= m.y && y < m.y + m.h {
                    let mx0 = r.x0.max(m.x);
                    let mx1 = r.x1.min(m.x + m.w);
                    if mx0 < mx1 {
                        let srow = m.row(y, mx0);
                        let dst_off = (mx0 - r.x0) as usize;
                        mrow[dst_off..dst_off + (mx1 - mx0) as usize].copy_from_slice(&srow[..(mx1 - mx0) as usize]);
                    }
                }
                Some(&mrow[..])
            }
            None => None,
        };
        let srow = &src.row(y, r.x0)[..w * src.n];
        if src.n == 4 {
            paint_rgba_span(dst, y, r.x0, srow, None, mask_row, alpha, blend);
        } else if src.n == 1 {
            // Alpha-only source: treat as black ink with that alpha.
            paint_solid_span(dst, y, r.x0, srow, mask_row, [0, 0, 0], alpha, blend);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gray_becomes_colours() {
        for len in [0, 1, 4, 5, 6, 7, 8, 9, 31, 64] {
            let gray: Vec<u8> = (0..len).map(|i| (i * 7 + 3) as u8).collect();
            for n in [3, 4] {
                let mut out = vec![9u8; len * n];
                gray_as_rgb(&gray, &mut out, n);
                assert!(out.chunks_exact(n).zip(&gray).all(|(o, &v)| o == &[v, v, v, 255][..n]), "{len} {n}");
            }
        }
    }

    #[test]
    fn the_painted_box() {
        let mut p = Pixmap::new(IRect::new(-5, 3, 60, 40), 4, true);
        assert!(p.painted().is_empty());
        p.row_mut(10, 7)[3] = 1;
        p.row_mut(30, -2)[..4].copy_from_slice(&[9; 4]);
        assert_eq!(p.painted(), IRect::new(3, 7, 13, 28));
    }

    #[test]
    fn mul255_exact_edges() {
        assert_eq!(mul255(255, 255), 255);
        assert_eq!(mul255(0, 255), 0);
        assert_eq!(mul255(255, 0), 0);
        assert_eq!(mul255(128, 255), 128);
    }

    #[test]
    fn solid_over_white() {
        let mut p = Pixmap::new(IRect::new(0, 0, 4, 1), 3, false);
        p.clear(255);
        paint_solid_span(&mut p, 0, 0, &[255, 128, 0, 255], None, [0, 0, 0], 255, BlendMode::Normal);
        assert_eq!(&p.data[..3], &[0, 0, 0]);
        assert!((p.data[3] as i32 - 127).abs() <= 1);
        assert_eq!(p.data[6], 255);
        paint_solid_span(&mut p, 0, 2, &[255], None, [255, 0, 0], 255, BlendMode::Multiply);
        assert_eq!(&p.data[6..9], &[255, 0, 0]);
    }

    /// The fast ways give what blending pixel by pixel does.
    #[test]
    fn bitmaps_as_pixel_by_pixel() {
        let mut s = 0x1234_5678_9ABC_DEFFu64;
        let mut rnd = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        for round in 0..400 {
            let mut a = Pixmap::filled(IRect::new(3, 5, 60, 40), 3, false, 0);
            a.data.iter_mut().for_each(|v| *v = rnd() as u8);
            let (x0, y0) = (3 + (rnd() % 50) as i32, 5 + (rnd() % 30) as i32);
            let r = IRect::new(x0, y0, (x0 + 1 + (rnd() % 30) as i32).min(60), (y0 + 1 + (rnd() % 9) as i32).min(40));
            let (w, h) = (r.width() as usize, r.height() as usize);
            let cov: Vec<u8> = (0..w * h + 8).map(|_| [0, 255, rnd() as u8, rnd() as u8][(rnd() % 4) as usize]).collect();
            let color = [rnd() as u8, if round % 2 == 0 { 0 } else { rnd() as u8 }, rnd() as u8];
            let (mut b, mut c) = (Pixmap { data: a.data.clone(), ..a }, Pixmap { data: a.data.clone(), ..a });
            for j in 0..h {
                let row = &cov[j * w..(j + 1) * w];
                for (i, &v) in row.iter().enumerate() {
                    let p = b.row_mut(r.y0 + j as i32, r.x0 + i as i32);
                    for k in 0..3 {
                        p[k] = (mul255(color[k] as u32, v as u32) + mul255(p[k] as u32, 255 - v as u32)) as u8;
                    }
                }
                paint_solid_span(&mut c, r.y0 + j as i32, r.x0, row, None, color, 255, BlendMode::Normal);
            }
            assert_eq!(c.data, b.data);
            if paint_bitmap(&mut a, r, &cov, w, color) {
                assert_eq!(a.data, b.data);
            }
        }
    }
}
