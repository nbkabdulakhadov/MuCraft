//! A small SIMD layer for the image codecs: four-lane `f32` vectors on
//! SSE2 (x86-64), NEON (AArch64) or plain arrays elsewhere, and integer
//! kernels for colour conversion and sample packing.

#[cfg(target_arch = "aarch64")]
use std::arch::aarch64::*;
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// Four `f32` lanes.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct F4(Inner);

#[cfg(target_arch = "x86_64")]
type Inner = __m128;
#[cfg(target_arch = "aarch64")]
type Inner = float32x4_t;
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
type Inner = [f32; 4];

// SSE2 and NEON are part of the x86-64 and AArch64 baselines, so the
// intrinsics below are always available on those targets.
impl F4 {
    #[inline(always)]
    pub fn splat(v: f32) -> F4 {
        #[cfg(target_arch = "x86_64")]
        unsafe {
            F4(_mm_set1_ps(v))
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            F4(vdupq_n_f32(v))
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        F4([v; 4])
    }

    /// Loads `s[0..4]`.
    #[inline(always)]
    pub fn load(s: &[f32]) -> F4 {
        assert!(s.len() >= 4);
        #[cfg(target_arch = "x86_64")]
        unsafe {
            F4(_mm_loadu_ps(s.as_ptr()))
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            F4(vld1q_f32(s.as_ptr()))
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        F4([s[0], s[1], s[2], s[3]])
    }

    /// Converts `s[0..4]`.
    #[inline(always)]
    pub fn from_i32(s: &[i32]) -> F4 {
        assert!(s.len() >= 4);
        #[cfg(target_arch = "x86_64")]
        unsafe {
            F4(_mm_cvtepi32_ps(_mm_loadu_si128(s.as_ptr() as *const __m128i)))
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            F4(vcvtq_f32_s32(vld1q_s32(s.as_ptr())))
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        F4([s[0] as f32, s[1] as f32, s[2] as f32, s[3] as f32])
    }

    #[inline(always)]
    pub fn store(self, d: &mut [f32]) {
        assert!(d.len() >= 4);
        #[cfg(target_arch = "x86_64")]
        unsafe {
            _mm_storeu_ps(d.as_mut_ptr(), self.0)
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            vst1q_f32(d.as_mut_ptr(), self.0)
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        d[..4].copy_from_slice(&self.0);
    }

    /// Rounds to the nearest integers and stores `d[0..4]`.
    #[inline(always)]
    pub fn store_i32(self, d: &mut [i32]) {
        assert!(d.len() >= 4);
        #[cfg(target_arch = "x86_64")]
        unsafe {
            _mm_storeu_si128(d.as_mut_ptr() as *mut __m128i, _mm_cvtps_epi32(self.0))
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            vst1q_s32(d.as_mut_ptr(), vcvtnq_s32_f32(self.0))
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        for i in 0..4 {
            d[i] = self.0[i].round_ties_even() as i32;
        }
    }

    /// Transposes four rows of four.
    #[inline(always)]
    pub fn transpose(a: F4, b: F4, c: F4, d: F4) -> (F4, F4, F4, F4) {
        #[cfg(target_arch = "x86_64")]
        unsafe {
            let t0 = _mm_unpacklo_ps(a.0, b.0);
            let t1 = _mm_unpacklo_ps(c.0, d.0);
            let t2 = _mm_unpackhi_ps(a.0, b.0);
            let t3 = _mm_unpackhi_ps(c.0, d.0);
            (F4(_mm_movelh_ps(t0, t1)), F4(_mm_movehl_ps(t1, t0)), F4(_mm_movelh_ps(t2, t3)), F4(_mm_movehl_ps(t3, t2)))
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            let ab = vtrnq_f32(a.0, b.0);
            let cd = vtrnq_f32(c.0, d.0);
            let r0 = vcombine_f32(vget_low_f32(ab.0), vget_low_f32(cd.0));
            let r1 = vcombine_f32(vget_low_f32(ab.1), vget_low_f32(cd.1));
            let r2 = vcombine_f32(vget_high_f32(ab.0), vget_high_f32(cd.0));
            let r3 = vcombine_f32(vget_high_f32(ab.1), vget_high_f32(cd.1));
            (F4(r0), F4(r1), F4(r2), F4(r3))
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        (F4([a.0[0], b.0[0], c.0[0], d.0[0]]), F4([a.0[1], b.0[1], c.0[1], d.0[1]]), F4([a.0[2], b.0[2], c.0[2], d.0[2]]), F4([a.0[3], b.0[3], c.0[3], d.0[3]]))
    }
}

macro_rules! op {
    ($tr:ident, $f:ident, $x86:ident, $arm:ident, $o:tt) => {
        impl std::ops::$tr for F4 {
            type Output = F4;
            #[inline(always)]
            fn $f(self, r: F4) -> F4 {
                #[cfg(target_arch = "x86_64")]
                unsafe {
                    F4($x86(self.0, r.0))
                }
                #[cfg(target_arch = "aarch64")]
                unsafe {
                    F4($arm(self.0, r.0))
                }
                #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
                F4([self.0[0] $o r.0[0], self.0[1] $o r.0[1], self.0[2] $o r.0[2], self.0[3] $o r.0[3]])
            }
        }
    };
}
op!(Add, add, _mm_add_ps, vaddq_f32, +);
op!(Sub, sub, _mm_sub_ps, vsubq_f32, -);
op!(Mul, mul, _mm_mul_ps, vmulq_f32, *);

/// The AAN butterflies of an 8-point inverse DCT on eight vectors.
#[inline(always)]
fn idct8(v: [F4; 8]) -> [F4; 8] {
    let s2 = F4::splat(1.414_213_5);
    let tmp10 = v[0] + v[4];
    let tmp11 = v[0] - v[4];
    let tmp13 = v[2] + v[6];
    let tmp12 = (v[2] - v[6]) * s2 - tmp13;
    let e0 = tmp10 + tmp13;
    let e3 = tmp10 - tmp13;
    let e1 = tmp11 + tmp12;
    let e2 = tmp11 - tmp12;
    let z13 = v[5] + v[3];
    let z10 = v[5] - v[3];
    let z11 = v[1] + v[7];
    let z12 = v[1] - v[7];
    let o7 = z11 + z13;
    let o11 = (z11 - z13) * s2;
    let z5 = (z10 + z12) * F4::splat(1.847_759);
    let o10 = F4::splat(1.082_392_2) * z12 - z5;
    let o12 = F4::splat(-2.613_126) * z10 + z5;
    let o6 = o12 - o7;
    let o5 = o11 - o6;
    let o4 = o10 + o5;
    [e0 + o7, e1 + o6, e2 + o5, e3 - o4, e3 + o4, e2 - o5, e1 - o6, e0 - o7]
}

/// 8×8 float AAN inverse DCT of `input` dequantised by `q` (prescaled,
/// including 1/8) into `out` (row-major).
pub fn idct8x8(input: &[i16; 64], q: &[f32; 64], out: &mut [f32; 64]) {
    // Columns, four at a time: vector r holds row r of four columns.
    let mut half = [[F4::splat(0.0); 8]; 2];
    for h in 0..2 {
        let mut v = [F4::splat(0.0); 8];
        for r in 0..8 {
            let o = r * 8 + h * 4;
            v[r] = F4::from_i32(&[input[o], input[o + 1], input[o + 2], input[o + 3]].map(|v| v as i32)) * F4::load(&q[o..o + 4]);
        }
        half[h] = idct8(v);
    }
    // Transpose so that each vector holds a column of four rows.
    let mut t = [[F4::splat(0.0); 8]; 2];
    for h in 0..2 {
        for rb in 0..2 {
            let (a, b, c, d) = F4::transpose(half[h][rb * 4], half[h][rb * 4 + 1], half[h][rb * 4 + 2], half[h][rb * 4 + 3]);
            // Columns h*4..h*4+4 of rows rb*4..rb*4+4.
            t[rb][h * 4] = a;
            t[rb][h * 4 + 1] = b;
            t[rb][h * 4 + 2] = c;
            t[rb][h * 4 + 3] = d;
        }
    }
    // Rows, four at a time: t[rb][c] holds column c of rows rb*4..rb*4+4.
    for rb in 0..2 {
        let r = idct8(t[rb]);
        for cb in 0..2 {
            let (a, b, c, d) = F4::transpose(r[cb * 4], r[cb * 4 + 1], r[cb * 4 + 2], r[cb * 4 + 3]);
            for (k, v) in [a, b, c, d].into_iter().enumerate() {
                let o = (rb * 4 + k) * 8 + cb * 4;
                v.store(&mut out[o..o + 4]);
            }
        }
    }
}

/// Writes `ws + level` rounded and clamped to `0..=maxv`, shifted right by
/// `shift`, as bytes: `rows` holds 8 rows of 8 at `stride`.
pub fn store8x8(ws: &[f32; 64], level: f32, maxv: i32, shift: u32, dst: &mut [u8], stride: usize) {
    let lv = F4::splat(level);
    let mut iv = [0i32; 8];
    for y in 0..8 {
        (F4::load(&ws[y * 8..y * 8 + 4]) + lv).store_i32(&mut iv[0..4]);
        (F4::load(&ws[y * 8 + 4..y * 8 + 8]) + lv).store_i32(&mut iv[4..8]);
        let row = &mut dst[y * stride..y * stride + 8];
        #[cfg(target_arch = "x86_64")]
        if shift == 0 && maxv == 255 {
            unsafe {
                let a = _mm_loadu_si128(iv.as_ptr() as *const __m128i);
                let b = _mm_loadu_si128(iv.as_ptr().add(4) as *const __m128i);
                let w = _mm_packs_epi32(a, b);
                let p = _mm_packus_epi16(w, w);
                _mm_storel_epi64(row.as_mut_ptr() as *mut __m128i, p);
            }
            continue;
        }
        for x in 0..8 {
            row[x] = (iv[x].clamp(0, maxv) >> shift) as u8;
        }
    }
}

/// [`idct8x8`] then [`store8x8`] in one step (AVX2 when the CPU has it,
/// with the same arithmetic, so the same result).
pub fn idct8x8_store(input: &[i16; 64], q: &[f32; 64], level: f32, maxv: i32, shift: u32, dst: &mut [u8], stride: usize) {
    #[cfg(target_arch = "x86_64")]
    if shift == 0 && maxv == 255 && dst.len() >= 7 * stride + 8 && std::arch::is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 is present; the 8 rows of 8 at `stride` are in `dst`.
        unsafe { avx2::idct8x8_store(input, q, level, dst, stride) };
        return;
    }
    let mut ws = [0f32; 64];
    idct8x8(input, q, &mut ws);
    store8x8(&ws, level, maxv, shift, dst, stride);
}

/// The means of 2 x 2 samples of what [`idct8x8`] gives, with `level`:
/// a block of 4 x 4. Two samples of a wave have the mean of one that is as
/// much lower as `q` is prescaled, taken in their middle; there the fast
/// waves of a block look like the slow ones.
pub fn idct4x4(input: &[i16; 64], q: &[f32; 64], level: f32) -> [[f32; 4]; 4] {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 is present.
        return unsafe { avx2::idct4x4(input, q, level) };
    }
    let four = |b: [f32; 8]| {
        let b = [b[0], b[1] - b[7], b[2] - b[6], b[3] - b[5]];
        let (e0, e1) = (b[0] + b[2] * HALF[1], b[0] - b[2] * HALF[1]);
        let (o0, o1) = (b[1] * HALF[0] + b[3] * HALF[2], b[1] * HALF[2] - b[3] * HALF[0]);
        [e0 + o0, e1 + o1, e1 - o1, e0 - o0]
    };
    let rows: [[f32; 4]; 8] = std::array::from_fn(|r| four(std::array::from_fn(|c| input[r * 8 + c] as f32 * q[r * 8 + c])));
    let columns: [[f32; 4]; 4] = std::array::from_fn(|c| four(rows.map(|r| r[c])));
    std::array::from_fn(|y| std::array::from_fn(|x| columns[x][y] + level))
}

/// The cosines of 1, 2 and 3 eighths of a half turn.
const HALF: [f32; 3] = [0.923_879_5, std::f32::consts::FRAC_1_SQRT_2, 0.382_683_43];

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::*;

    /// The butterflies of `super::idct8`, eight lanes wide.
    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn idct8(v: [__m256; 8]) -> [__m256; 8] {
        let (add, sub, mul) = (_mm256_add_ps, _mm256_sub_ps, _mm256_mul_ps);
        let s2 = _mm256_set1_ps(1.414_213_5);
        let tmp10 = add(v[0], v[4]);
        let tmp11 = sub(v[0], v[4]);
        let tmp13 = add(v[2], v[6]);
        let tmp12 = sub(mul(sub(v[2], v[6]), s2), tmp13);
        let e0 = add(tmp10, tmp13);
        let e3 = sub(tmp10, tmp13);
        let e1 = add(tmp11, tmp12);
        let e2 = sub(tmp11, tmp12);
        let z13 = add(v[5], v[3]);
        let z10 = sub(v[5], v[3]);
        let z11 = add(v[1], v[7]);
        let z12 = sub(v[1], v[7]);
        let o7 = add(z11, z13);
        let o11 = mul(sub(z11, z13), s2);
        let z5 = mul(add(z10, z12), _mm256_set1_ps(1.847_759));
        let o10 = sub(mul(_mm256_set1_ps(1.082_392_2), z12), z5);
        let o12 = add(mul(_mm256_set1_ps(-2.613_126), z10), z5);
        let o6 = sub(o12, o7);
        let o5 = sub(o11, o6);
        let o4 = add(o10, o5);
        [add(e0, o7), add(e1, o6), add(e2, o5), sub(e3, o4), add(e3, o4), sub(e2, o5), sub(e1, o6), sub(e0, o7)]
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn transpose(r: [__m256; 8]) -> [__m256; 8] {
        let t0 = _mm256_unpacklo_ps(r[0], r[1]);
        let t1 = _mm256_unpackhi_ps(r[0], r[1]);
        let t2 = _mm256_unpacklo_ps(r[2], r[3]);
        let t3 = _mm256_unpackhi_ps(r[2], r[3]);
        let t4 = _mm256_unpacklo_ps(r[4], r[5]);
        let t5 = _mm256_unpackhi_ps(r[4], r[5]);
        let t6 = _mm256_unpacklo_ps(r[6], r[7]);
        let t7 = _mm256_unpackhi_ps(r[6], r[7]);
        let u0 = _mm256_shuffle_ps::<0x44>(t0, t2);
        let u1 = _mm256_shuffle_ps::<0xEE>(t0, t2);
        let u2 = _mm256_shuffle_ps::<0x44>(t1, t3);
        let u3 = _mm256_shuffle_ps::<0xEE>(t1, t3);
        let u4 = _mm256_shuffle_ps::<0x44>(t4, t6);
        let u5 = _mm256_shuffle_ps::<0xEE>(t4, t6);
        let u6 = _mm256_shuffle_ps::<0x44>(t5, t7);
        let u7 = _mm256_shuffle_ps::<0xEE>(t5, t7);
        [
            _mm256_permute2f128_ps::<0x20>(u0, u4),
            _mm256_permute2f128_ps::<0x20>(u1, u5),
            _mm256_permute2f128_ps::<0x20>(u2, u6),
            _mm256_permute2f128_ps::<0x20>(u3, u7),
            _mm256_permute2f128_ps::<0x31>(u0, u4),
            _mm256_permute2f128_ps::<0x31>(u1, u5),
            _mm256_permute2f128_ps::<0x31>(u2, u6),
            _mm256_permute2f128_ps::<0x31>(u3, u7),
        ]
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn row(input: &[i16; 64], q: &[f32; 64], r: usize) -> __m256 {
        // SAFETY: there are eight rows of eight in both.
        unsafe {
            let c = _mm256_cvtepi32_ps(_mm256_cvtepi16_epi32(_mm_loadu_si128(input[r * 8..r * 8 + 8].as_ptr() as *const __m128i)));
            _mm256_mul_ps(c, _mm256_loadu_ps(q[r * 8..r * 8 + 8].as_ptr()))
        }
    }

    /// See `super::idct4x4`.
    #[target_feature(enable = "avx2")]
    pub unsafe fn idct4x4(input: &[i16; 64], q: &[f32; 64], level: f32) -> [[f32; 4]; 4] {
        unsafe {
            let of = |r| row(input, q, r);
            let pair = |a, b| _mm256_sub_ps(of(a), of(b));
            let (b0, b1, b2, b3) = (of(0), pair(1, 7), pair(2, 6), pair(3, 5));
            let [c1, c2, c3] = super::HALF.map(|c| _mm256_set1_ps(c));
            let (add, sub, mul) = (_mm256_add_ps, _mm256_sub_ps, _mm256_mul_ps);
            let k = mul(b2, c2);
            let (e0, e1) = (add(b0, k), sub(b0, k));
            let (o0, o1) = (add(mul(b1, c1), mul(b3, c3)), sub(mul(b1, c3), mul(b3, c1)));
            // Each of these rows: its first half, less the other backwards.
            let keep = _mm_castsi128_ps(_mm_setr_epi32(0, -1, -1, -1));
            let fold = |r: __m256| {
                let other = _mm256_extractf128_ps::<1>(r);
                _mm_sub_ps(_mm256_castps256_ps128(r), _mm_and_ps(_mm_shuffle_ps::<0b01_10_11_00>(other, other), keep))
            };
            let (mut b0, mut b1, mut b2, mut b3) = (fold(add(e0, o0)), fold(add(e1, o1)), fold(sub(e1, o1)), fold(sub(e0, o0)));
            _MM_TRANSPOSE4_PS(&mut b0, &mut b1, &mut b2, &mut b3);
            let [c1, c2, c3] = super::HALF.map(|c| _mm_set1_ps(c));
            let (add, sub, mul) = (_mm_add_ps, _mm_sub_ps, _mm_mul_ps);
            let k = mul(b2, c2);
            let b0 = add(b0, _mm_set1_ps(level));
            let (e0, e1) = (add(b0, k), sub(b0, k));
            let (o0, o1) = (add(mul(b1, c1), mul(b3, c3)), sub(mul(b1, c3), mul(b3, c1)));
            let mut out = (add(e0, o0), add(e1, o1), sub(e1, o1), sub(e0, o0));
            _MM_TRANSPOSE4_PS(&mut out.0, &mut out.1, &mut out.2, &mut out.3);
            std::mem::transmute([out.0, out.1, out.2, out.3])
        }
    }

    /// Columns (each vector a row of eight), transpose, rows, transpose
    /// back, then round, clamp to bytes and store; 8-bit samples only.
    #[target_feature(enable = "avx2")]
    pub unsafe fn idct8x8_store(input: &[i16; 64], q: &[f32; 64], level: f32, dst: &mut [u8], stride: usize) {
        unsafe {
            let mut v = [_mm256_setzero_ps(); 8];
            for (r, v) in v.iter_mut().enumerate() {
                *v = row(input, q, r);
            }
            let rows = transpose(idct8(transpose(idct8(v))));
            let lv = _mm256_set1_ps(level);
            for (y, r) in rows.iter().enumerate() {
                let iv = _mm256_cvtps_epi32(_mm256_add_ps(*r, lv));
                let w = _mm_packs_epi32(_mm256_castsi256_si128(iv), _mm256_extracti128_si256::<1>(iv));
                _mm_storel_epi64(dst.as_mut_ptr().add(y * stride) as *mut __m128i, _mm_packus_epi16(w, w));
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use std::arch::x86_64::*;

    /// R, G and B (16-bit lanes) of the 8 pixels at `y`, `cb`, `cr`; each
    /// product is rounded once, in 32 bits, through `_mm_madd_epi16` on
    /// (value, 1) pairs: R and B in 1/16384, G (both terms together) in
    /// 1/32768.
    #[inline(always)]
    pub unsafe fn ycc8(y: *const u8, cb: *const u8, cr: *const u8) -> (__m128i, __m128i, __m128i) {
        unsafe {
            let zero = _mm_setzero_si128();
            let c128 = _mm_set1_epi16(128);
            let one = _mm_set1_epi16(1);
            let k_r = _mm_set1_epi32((8192i32 << 16) | 22970); // 1.402
            let k_b = _mm_set1_epi32((8192i32 << 16) | 29032); // 1.772
            let k_g = _mm_set1_epi32(((-23401i32) << 16) | ((-11277i32) & 0xFFFF));
            let rnd = _mm_set1_epi32(1 << 14);
            let ld = |p: *const u8| _mm_unpacklo_epi8(_mm_loadl_epi64(p as *const __m128i), zero);
            let yy = ld(y);
            let cbv = _mm_sub_epi16(ld(cb), c128);
            let crv = _mm_sub_epi16(ld(cr), c128);
            let mul = |v: __m128i, k: __m128i| {
                let lo = _mm_srai_epi32(_mm_madd_epi16(_mm_unpacklo_epi16(v, one), k), 14);
                let hi = _mm_srai_epi32(_mm_madd_epi16(_mm_unpackhi_epi16(v, one), k), 14);
                _mm_packs_epi32(lo, hi)
            };
            let r = _mm_add_epi16(yy, mul(crv, k_r));
            let b = _mm_add_epi16(yy, mul(cbv, k_b));
            let gl = _mm_srai_epi32(_mm_add_epi32(_mm_madd_epi16(_mm_unpacklo_epi16(cbv, crv), k_g), rnd), 15);
            let gh = _mm_srai_epi32(_mm_add_epi32(_mm_madd_epi16(_mm_unpackhi_epi16(cbv, crv), k_g), rnd), 15);
            let g = _mm_add_epi16(yy, _mm_packs_epi32(gl, gh));
            (r, g, b)
        }
    }

    /// For each byte of three 16-byte blocks of RGB output, the index of
    /// the pixel whose channel `c` goes there (0x80: another channel).
    const fn masks(c: usize) -> [[u8; 16]; 3] {
        let mut m = [[0x80u8; 16]; 3];
        let mut k = 0;
        while k < 48 {
            if k % 3 == c {
                m[k / 16][k % 16] = (k / 3) as u8;
            }
            k += 1;
        }
        m
    }
    const MR: [[u8; 16]; 3] = masks(0);
    const MG: [[u8; 16]; 3] = masks(1);
    const MB: [[u8; 16]; 3] = masks(2);

    /// Converts and interleaves 16 pixels at a time; returns how many
    /// pixels it did. The slices must hold `n` samples (`3n` in `out`).
    #[target_feature(enable = "ssse3")]
    pub unsafe fn ycc_rgb_ssse3(y: &[u8], cb: &[u8], cr: &[u8], out: &mut [u8], n: usize) -> usize {
        let mut x = 0;
        unsafe {
            let ld = |m: &[u8; 16]| _mm_loadu_si128(m.as_ptr() as *const __m128i);
            let (mr, mg, mb) = ([ld(&MR[0]), ld(&MR[1]), ld(&MR[2])], [ld(&MG[0]), ld(&MG[1]), ld(&MG[2])], [ld(&MB[0]), ld(&MB[1]), ld(&MB[2])]);
            while x + 16 <= n {
                let (r0, g0, b0) = ycc8(y.as_ptr().add(x), cb.as_ptr().add(x), cr.as_ptr().add(x));
                let (r1, g1, b1) = ycc8(y.as_ptr().add(x + 8), cb.as_ptr().add(x + 8), cr.as_ptr().add(x + 8));
                let (r, g, b) = (_mm_packus_epi16(r0, r1), _mm_packus_epi16(g0, g1), _mm_packus_epi16(b0, b1));
                let o = out.as_mut_ptr().add(x * 3) as *mut __m128i;
                for k in 0..3 {
                    let v = _mm_or_si128(_mm_or_si128(_mm_shuffle_epi8(r, mr[k]), _mm_shuffle_epi8(g, mg[k])), _mm_shuffle_epi8(b, mb[k]));
                    _mm_storeu_si128(o.add(k), v);
                }
                x += 16;
            }
        }
        x
    }

    /// The same 8 pixels at a time with SSE2 only (scalar interleaving).
    pub unsafe fn ycc_rgb_sse2(y: &[u8], cb: &[u8], cr: &[u8], out: &mut [u8], n: usize) -> usize {
        let mut x = 0;
        let (mut r8, mut g8, mut b8) = ([0u8; 16], [0u8; 16], [0u8; 16]);
        unsafe {
            while x + 8 <= n {
                let (r, g, b) = ycc8(y.as_ptr().add(x), cb.as_ptr().add(x), cr.as_ptr().add(x));
                _mm_storel_epi64(r8.as_mut_ptr() as *mut __m128i, _mm_packus_epi16(r, r));
                _mm_storel_epi64(g8.as_mut_ptr() as *mut __m128i, _mm_packus_epi16(g, g));
                _mm_storel_epi64(b8.as_mut_ptr() as *mut __m128i, _mm_packus_epi16(b, b));
                let o = &mut out[x * 3..x * 3 + 24];
                for i in 0..8 {
                    o[i * 3] = r8[i];
                    o[i * 3 + 1] = g8[i];
                    o[i * 3 + 2] = b8[i];
                }
                x += 8;
            }
        }
        x
    }
}

/// Which of 64 numbers are not zero, the first being the lowest bit.
#[inline(always)]
pub fn nonzero(v: &[i16; 64]) -> u64 {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: SSE2 is always there, and all is read from within `v`.
    unsafe {
        let at = |i: usize| _mm_loadu_si128(v.as_ptr().add(i * 8) as *const __m128i);
        let zeros = |i: usize| _mm_movemask_epi8(_mm_cmpeq_epi8(_mm_packs_epi16(at(i * 2), at(i * 2 + 1)), _mm_setzero_si128())) as u16 as u64;
        !(zeros(0) | zeros(1) << 16 | zeros(2) << 32 | zeros(3) << 48)
    }
    #[cfg(not(target_arch = "x86_64"))]
    v.iter().enumerate().fold(0, |m, (i, v)| m | ((*v != 0) as u64) << i)
}

/// YCbCr (JFIF, full range) to interleaved RGB for one row.
pub fn ycc_to_rgb(y: &[u8], cb: &[u8], cr: &[u8], out: &mut [u8]) {
    let n = y.len().min(cb.len()).min(cr.len()).min(out.len() / 3);
    let mut x = 0;
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: the lengths are checked above; SSSE3 only when present.
        if std::arch::is_x86_feature_detected!("ssse3") {
            x = unsafe { x86::ycc_rgb_ssse3(y, cb, cr, out, n) };
        }
        x += unsafe { x86::ycc_rgb_sse2(&y[x..], &cb[x..], &cr[x..], &mut out[x * 3..], n - x) };
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let mut tmp = [0i32; 4];
        while x + 4 <= n {
            let f = |s: &[u8]| F4::from_i32(&[s[x] as i32, s[x + 1] as i32, s[x + 2] as i32, s[x + 3] as i32]);
            let yy = f(y);
            let cbv = f(cb) - F4::splat(128.0);
            let crv = f(cr) - F4::splat(128.0);
            let mut put = |v: F4, c: usize| {
                v.store_i32(&mut tmp);
                for i in 0..4 {
                    out[(x + i) * 3 + c] = tmp[i].clamp(0, 255) as u8;
                }
            };
            put(yy + crv * F4::splat(1.402), 0);
            put(yy - cbv * F4::splat(0.344_136) - crv * F4::splat(0.714_136), 1);
            put(yy + cbv * F4::splat(1.772), 2);
            x += 4;
        }
    }
    for i in x..n {
        let (yy, cbv, crv) = (y[i] as f32, cb[i] as f32 - 128.0, cr[i] as f32 - 128.0);
        out[i * 3] = (yy + 1.402 * crv).round().clamp(0.0, 255.0) as u8;
        out[i * 3 + 1] = (yy - 0.344_136 * cbv - 0.714_136 * crv).round().clamp(0.0, 255.0) as u8;
        out[i * 3 + 2] = (yy + 1.772 * cbv).round().clamp(0.0, 255.0) as u8;
    }
}

/// Doubles a row horizontally with the triangle filter. `src` holds samples
/// scaled by 4 (after a 3:1 vertical blend, at most 1020); output pixel `2i`
/// is (3·s[i] + s[i−1] + 8) / 16 and `2i + 1` is (3·s[i] + s[i+1] + 8) / 16,
/// the ends repeating their sample.
pub fn upsample_h2(src: &[u16], out: &mut [u8]) {
    let n = out.len();
    if src.is_empty() || n == 0 {
        return;
    }
    let last = src.len() - 1;
    let pairs = (n / 2).min(src.len());
    let pair = |i: usize, out: &mut [u8]| {
        let c = src[i] as u32 * 3;
        let l = src[i.saturating_sub(1)] as u32;
        let r = src[(i + 1).min(last)] as u32;
        out[2 * i] = ((c + l + 8) >> 4) as u8;
        out[2 * i + 1] = ((c + r + 8) >> 4) as u8;
    };
    let mut i = 0;
    #[cfg(target_arch = "x86_64")]
    if pairs > 1 {
        pair(0, out);
        i = 1;
        // SAFETY: i - 1 .. i + 9 is inside src and 2i .. 2i + 16 inside out
        // (pairs ≤ n / 2).
        unsafe {
            let eight = _mm_set1_epi16(8);
            while i + 8 <= pairs && i + 9 <= src.len() {
                let p = src.as_ptr().add(i);
                let c = _mm_loadu_si128(p as *const __m128i);
                let l = _mm_loadu_si128(p.sub(1) as *const __m128i);
                let r = _mm_loadu_si128(p.add(1) as *const __m128i);
                let c3 = _mm_add_epi16(_mm_add_epi16(c, c), _mm_add_epi16(c, eight));
                let even = _mm_srli_epi16(_mm_add_epi16(c3, l), 4);
                let odd = _mm_srli_epi16(_mm_add_epi16(c3, r), 4);
                let v = _mm_packus_epi16(_mm_unpacklo_epi16(even, odd), _mm_unpackhi_epi16(even, odd));
                _mm_storeu_si128(out.as_mut_ptr().add(2 * i) as *mut __m128i, v);
                i += 8;
            }
        }
    }
    while i < pairs {
        pair(i, out);
        i += 1;
    }
    // An odd last column (or columns past the source) by the same filter.
    for x in pairs * 2..n {
        let i = (x / 2).min(last);
        let nb = if x % 2 == 0 { src[i.saturating_sub(1)] } else { src[(i + 1).min(last)] };
        out[x] = ((src[i] as u32 * 3 + nb as u32 + 8) >> 4) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idct_matches_reference() {
        // A reference separable IDCT in f64.
        let mut input = [0i16; 64];
        for (i, v) in input.iter_mut().enumerate() {
            *v = ((i * 37 + 11) % 23) as i16 - 11;
        }
        // AAN prescale: q = 1/8 · a(u) a(v) with a(0)=1, a(k)=cos(kπ/16)·√2.
        let a = |k: usize| if k == 0 { 1.0 } else { (k as f64 * std::f64::consts::PI / 16.0).cos() * std::f64::consts::SQRT_2 };
        let mut q = [0f32; 64];
        for u in 0..8 {
            for v in 0..8 {
                q[u * 8 + v] = (a(u) * a(v) / 8.0) as f32;
            }
        }
        let mut out = [0f32; 64];
        idct8x8(&input, &q, &mut out);
        for y in 0..8 {
            for x in 0..8 {
                let mut s = 0.0;
                for u in 0..8 {
                    for v in 0..8 {
                        let cu = if u == 0 { 1.0 / std::f64::consts::SQRT_2 } else { 1.0 };
                        let cv = if v == 0 { 1.0 / std::f64::consts::SQRT_2 } else { 1.0 };
                        s += cu * cv * input[u * 8 + v] as f64 * (((2 * y + 1) * u) as f64 * std::f64::consts::PI / 16.0).cos() * (((2 * x + 1) * v) as f64 * std::f64::consts::PI / 16.0).cos();
                    }
                }
                s /= 4.0;
                assert!((out[y * 8 + x] as f64 - s).abs() < 1e-3, "({x},{y}) {} vs {s}", out[y * 8 + x]);
            }
        }
    }

    #[test]
    fn a_block_of_half_the_size() {
        for only in [None, Some(0), Some(4), Some(7), Some(9), Some(37), Some(63)] {
            let input: [i16; 64] = std::array::from_fn(|i| if only.is_none_or(|k| k == i) { (i * 37 % 41) as i16 * 9 - 170 } else { 0 });
            let a = |k: usize| if k == 0 { 1.0 } else { (k as f32 * std::f32::consts::PI / 16.0).cos() * std::f32::consts::SQRT_2 };
            let q: [f32; 64] = std::array::from_fn(|i| a(i / 8) * a(i % 8) / 8.0);
            let mut all = [0f32; 64];
            idct8x8(&input, &q, &mut all);
            for (y, row) in idct4x4(&input, &q, 128.0).iter().enumerate() {
                for (x, v) in row.iter().enumerate() {
                    let i = y * 16 + x * 2;
                    let mean = (all[i] + all[i + 1] + all[i + 8] + all[i + 9]) / 4.0 + 128.0;
                    assert!((v - mean).abs() < 0.01, "{only:?} ({x}, {y}): {v}, not {mean}");
                }
            }
        }
    }

    #[test]
    fn colour_conversion() {
        let y: Vec<u8> = (0..37).map(|i| (i * 7) as u8).collect();
        let cb: Vec<u8> = (0..37).map(|i| (255 - i * 5) as u8).collect();
        let cr: Vec<u8> = (0..37).map(|i| (i * 13 % 256) as u8).collect();
        let mut out = vec![0u8; 37 * 3];
        ycc_to_rgb(&y, &cb, &cr, &mut out);
        for i in 0..37 {
            let (yy, b, r) = (y[i] as f64, cb[i] as f64 - 128.0, cr[i] as f64 - 128.0);
            let want = [yy + 1.402 * r, yy - 0.344136 * b - 0.714136 * r, yy + 1.772 * b].map(|v| v.round().clamp(0.0, 255.0) as i32);
            for c in 0..3 {
                assert!((out[i * 3 + c] as i32 - want[c]).abs() <= 1, "pixel {i} ch {c}: {} vs {}", out[i * 3 + c], want[c]);
            }
        }
    }
}
