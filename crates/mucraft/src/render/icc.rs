//! ICC colour management (ICC.1 v2/v4): profile parsing and device-to-sRGB
//! transforms for matrix/TRC (RGB), gray TRC and LUT-based (mft1, mft2,
//! mAB) profiles with XYZ or Lab connection spaces.
//!
//! Transforms are sampled into a regular grid once and evaluated with
//! multilinear interpolation, so image conversion is fast.

use std::sync::{Arc, OnceLock};

#[derive(Debug, Clone)]
enum Curve {
    Identity,
    Gamma(f32),
    Table(Vec<f32>),
    Para(u16, [f32; 7]),
}

impl Curve {
    fn eval(&self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        match self {
            Curve::Identity => x,
            Curve::Gamma(g) => x.powf(*g),
            Curve::Table(t) => {
                let n = t.len();
                if n == 0 {
                    return x;
                }
                if n == 1 {
                    return t[0];
                }
                let p = x * (n - 1) as f32;
                let i = (p as usize).min(n - 2);
                let f = p - i as f32;
                t[i] + (t[i + 1] - t[i]) * f
            }
            Curve::Para(ty, p) => {
                let (g, a, b, c, d, e, f) = (p[0], p[1], p[2], p[3], p[4], p[5], p[6]);
                let v = match ty {
                    0 => x.powf(g),
                    1 => {
                        if x >= -b / a {
                            (a * x + b).max(0.0).powf(g)
                        } else {
                            0.0
                        }
                    }
                    2 => {
                        if x >= -b / a {
                            (a * x + b).max(0.0).powf(g) + c
                        } else {
                            c
                        }
                    }
                    3 => {
                        if x >= d {
                            (a * x + b).max(0.0).powf(g)
                        } else {
                            c * x
                        }
                    }
                    _ => {
                        if x >= d {
                            (a * x + b).max(0.0).powf(g) + e
                        } else {
                            c * x + f
                        }
                    }
                };
                v.clamp(0.0, 1.0)
            }
        }
    }
}

#[derive(Debug, Clone)]
struct Lut {
    a_curves: Vec<Curve>,
    grid: Vec<usize>,
    clut: Vec<f32>,
    out_n: usize,
    m_curves: Vec<Curve>,
    matrix: Option<[f32; 12]>,
    b_curves: Vec<Curve>,
    /// PCS encoding of the output: 0 XYZ, 1 Lab legacy 16-bit, 2 Lab v4/8-bit.
    pcs: u8,
}

#[derive(Debug, Clone)]
enum Kind {
    MatrixTrc { trc: [Curve; 3], m: [[f32; 3]; 3] },
    GrayTrc(Curve),
    Lut(Lut),
}

#[derive(Debug, Clone)]
pub struct IccProfile {
    pub n: usize,
    pub space: [u8; 4],
    kind: Kind,
    /// Black point (D50 XYZ) for black point compensation.
    bp: [f32; 3],
}

fn be16(d: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*d.get(p)?, *d.get(p + 1)?]))
}

fn be32(d: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_be_bytes([*d.get(p)?, *d.get(p + 1)?, *d.get(p + 2)?, *d.get(p + 3)?]))
}

fn s15(d: &[u8], p: usize) -> Option<f32> {
    Some(be32(d, p)? as i32 as f32 / 65536.0)
}

/// Parses a curv/para element at `p`; returns the curve and its byte size.
fn parse_curve(d: &[u8], p: usize) -> Option<(Curve, usize)> {
    let sig = d.get(p..p + 4)?;
    match sig {
        b"curv" => {
            let n = be32(d, p + 8)? as usize;
            if n > 1 << 16 {
                return None;
            }
            let c = match n {
                0 => Curve::Identity,
                1 => Curve::Gamma(be16(d, p + 12)? as f32 / 256.0),
                _ => Curve::Table((0..n).map(|i| be16(d, p + 12 + 2 * i).map(|v| v as f32 / 65535.0)).collect::<Option<Vec<_>>>()?),
            };
            Some((c, 12 + 2 * n))
        }
        b"para" => {
            let ty = be16(d, p + 8)?;
            let np = match ty {
                0 => 1,
                1 => 3,
                2 => 4,
                3 => 5,
                4 => 7,
                _ => return None,
            };
            let mut v = [1f32, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
            for i in 0..np {
                v[i] = s15(d, p + 12 + 4 * i)?;
            }
            Some((Curve::Para(ty, v), 12 + 4 * np))
        }
        _ => None,
    }
}

fn parse_curves(d: &[u8], mut p: usize, n: usize) -> Option<Vec<Curve>> {
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        let (c, sz) = parse_curve(d, p)?;
        v.push(c);
        p += sz.div_ceil(4) * 4;
    }
    Some(v)
}

fn parse_lut(d: &[u8], pcs_lab: bool) -> Option<Lut> {
    let sig = d.get(0..4)?;
    let inn = *d.get(8)? as usize;
    let outn = *d.get(9)? as usize;
    if inn == 0 || inn > 8 || outn == 0 || outn > 8 {
        return None;
    }
    match sig {
        b"mft1" | b"mft2" => {
            let g = *d.get(10)? as usize;
            if g < 2 {
                return None;
            }
            let wide = sig == b"mft2";
            let (in_entries, out_entries, mut p) = if wide { (be16(d, 48)? as usize, be16(d, 50)? as usize, 52) } else { (256, 256, 48) };
            let bytes = if wide { 2 } else { 1 };
            let maxv = if wide { 65535.0 } else { 255.0 };
            let read = |p: usize| -> Option<f32> { Some(if wide { be16(d, p)? as f32 } else { *d.get(p)? as f32 } / maxv) };
            let mut a_curves = Vec::new();
            for _ in 0..inn {
                let t = (0..in_entries).map(|i| read(p + i * bytes)).collect::<Option<Vec<_>>>()?;
                p += in_entries * bytes;
                a_curves.push(Curve::Table(t));
            }
            let cells = g.checked_pow(inn as u32)?;
            if cells * outn > 1 << 22 {
                return None;
            }
            let clut = (0..cells * outn).map(|i| read(p + i * bytes)).collect::<Option<Vec<_>>>()?;
            p += cells * outn * bytes;
            let mut b_curves = Vec::new();
            for _ in 0..outn {
                let t = (0..out_entries).map(|i| read(p + i * bytes)).collect::<Option<Vec<_>>>()?;
                p += out_entries * bytes;
                b_curves.push(Curve::Table(t));
            }
            Some(Lut {
                a_curves,
                grid: vec![g; inn],
                clut,
                out_n: outn,
                m_curves: vec![],
                matrix: None,
                b_curves,
                pcs: if !pcs_lab {
                    0
                } else if wide {
                    1
                } else {
                    2
                },
            })
        }
        b"mAB " => {
            let off_b = be32(d, 12)? as usize;
            let off_m = be32(d, 16)? as usize;
            let off_c = be32(d, 24)? as usize;
            let off_m2 = be32(d, 20)? as usize;
            let off_a = be32(d, 28)? as usize;
            let b_curves = if off_b > 0 { parse_curves(d, off_b, outn)? } else { vec![] };
            let m_curves = if off_m2 > 0 { parse_curves(d, off_m2, outn)? } else { vec![] };
            let matrix = if off_m > 0 {
                let mut m = [0f32; 12];
                for (i, v) in m.iter_mut().enumerate() {
                    *v = s15(d, off_m + 4 * i)?;
                }
                Some(m)
            } else {
                None
            };
            let a_curves = if off_a > 0 { parse_curves(d, off_a, inn)? } else { vec![] };
            let (grid, clut) = if off_c > 0 {
                let grid: Vec<usize> = (0..inn).map(|i| *d.get(off_c + i).unwrap_or(&2) as usize).collect();
                let prec = *d.get(off_c + 16)? as usize;
                let cells: usize = grid.iter().product();
                if cells * outn > 1 << 22 || grid.iter().any(|&g| g < 2) {
                    return None;
                }
                let base = off_c + 20;
                let clut = (0..cells * outn)
                    .map(|i| if prec == 2 { be16(d, base + 2 * i).map(|v| v as f32 / 65535.0) } else { d.get(base + i).map(|&v| v as f32 / 255.0) })
                    .collect::<Option<Vec<_>>>()?;
                (grid, clut)
            } else {
                (vec![], vec![])
            };
            Some(Lut { a_curves, grid, clut, out_n: outn, m_curves, matrix, b_curves, pcs: if pcs_lab { 2 } else { 0 } })
        }
        _ => None,
    }
}

impl Lut {
    /// Evaluates to D50 XYZ (PCS).
    fn eval(&self, input: &[f32]) -> [f32; 3] {
        let n = input.len().min(8);
        let mut x = [0f32; 8];
        for i in 0..n {
            x[i] = match self.a_curves.get(i) {
                Some(c) => c.eval(input[i]),
                None => input[i].clamp(0.0, 1.0),
            };
        }
        let mut y = [0f32; 8];
        if self.clut.is_empty() {
            y[..n.min(self.out_n)].copy_from_slice(&x[..n.min(self.out_n)]);
        } else {
            // Multilinear interpolation over 2^n corners.
            let mut base = [0usize; 8];
            let mut frac = [0f32; 8];
            let mut strides = [0usize; 8];
            let mut s = self.out_n;
            for i in (0..n).rev() {
                strides[i] = s;
                s *= self.grid[i];
            }
            for i in 0..n {
                let p = x[i] * (self.grid[i] - 1) as f32;
                let b = (p as usize).min(self.grid[i] - 2);
                base[i] = b;
                frac[i] = p - b as f32;
            }
            for corner in 0..(1usize << n) {
                let mut w = 1f32;
                let mut idx = 0usize;
                for i in 0..n {
                    let hi = corner >> i & 1 == 1;
                    w *= if hi { frac[i] } else { 1.0 - frac[i] };
                    idx += (base[i] + hi as usize) * strides[i];
                }
                if w == 0.0 {
                    continue;
                }
                for o in 0..self.out_n.min(8) {
                    y[o] += w * self.clut.get(idx + o).copied().unwrap_or(0.0);
                }
            }
        }
        for (i, c) in self.m_curves.iter().enumerate().take(3) {
            y[i] = c.eval(y[i]);
        }
        if let Some(m) = &self.matrix {
            let (a, b, c) = (y[0], y[1], y[2]);
            y[0] = m[0] * a + m[1] * b + m[2] * c + m[9];
            y[1] = m[3] * a + m[4] * b + m[5] * c + m[10];
            y[2] = m[6] * a + m[7] * b + m[8] * c + m[11];
        }
        for (i, c) in self.b_curves.iter().enumerate().take(3) {
            y[i] = c.eval(y[i]);
        }
        match self.pcs {
            0 => {
                let k = 65535.0 / 32768.0;
                [y[0] * k, y[1] * k, y[2] * k]
            }
            1 => {
                let l = y[0] * 65535.0 / 65280.0 * 100.0;
                let a = y[1] * 65535.0 / 256.0 - 128.0;
                let b = y[2] * 65535.0 / 256.0 - 128.0;
                lab_to_xyz(l, a, b)
            }
            _ => lab_to_xyz(y[0] * 100.0, y[1] * 255.0 - 128.0, y[2] * 255.0 - 128.0),
        }
    }
}

/// D50 XYZ (PCS) to gamma-encoded sRGB, Bradford-adapted to D65.
fn xyz_to_srgb(x: f32, y: f32, z: f32) -> [f32; 3] {
    let r = 3.133_856 * x - 1.616_866_7 * y - 0.490_614_6 * z;
    let g = -0.978_768_4 * x + 1.916_141_5 * y + 0.033_454 * z;
    let b = 0.071_945_3 * x - 0.228_991_4 * y + 1.405_242_7 * z;
    [gamma(r), gamma(g), gamma(b)]
}

fn gamma(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

fn lab_to_xyz(l: f32, a: f32, b: f32) -> [f32; 3] {
    let fy = (l + 16.0) / 116.0;
    let fx = fy + a / 500.0;
    let fz = fy - b / 200.0;
    let f = |t: f32| if t > 6.0 / 29.0 { t * t * t } else { 108.0 / 841.0 * (t - 4.0 / 29.0) };
    [0.9642 * f(fx), f(fy), 0.8249 * f(fz)]
}

const D50: [f32; 3] = [0.9642, 1.0, 0.8249];

/// Black point compensation: maps the profile's black point to zero while
/// keeping the white point (linear scaling in XYZ, per component).
fn bpc(xyz: [f32; 3], bp: &[f32; 3]) -> [f32; 3] {
    let mut o = [0f32; 3];
    for i in 0..3 {
        let span = D50[i] - bp[i];
        o[i] = if span > 1e-6 { (xyz[i] - bp[i]) * D50[i] / span } else { xyz[i] };
    }
    o
}

impl IccProfile {
    pub fn parse(d: &[u8]) -> Option<IccProfile> {
        if d.len() < 132 || &d[36..40] != b"acsp" {
            return None;
        }
        let mut space = [0u8; 4];
        space.copy_from_slice(&d[16..20]);
        let pcs_lab = &d[20..24] == b"Lab ";
        let n = match &space {
            b"GRAY" => 1,
            b"RGB " | b"Lab " | b"XYZ " | b"YCbr" | b"Yxy " | b"HSV " | b"HLS " | b"CMY " | b"Luv " => 3,
            b"CMYK" => 4,
            s if s[1..] == *b"CLR" => (s[0] as char).to_digit(16)? as usize,
            _ => return None,
        };
        let count = be32(d, 128)? as usize;
        if count > 1000 {
            return None;
        }
        let mut tags: Vec<([u8; 4], usize, usize)> = Vec::new();
        for i in 0..count {
            let p = 132 + 12 * i;
            let sig: [u8; 4] = d.get(p..p + 4)?.try_into().ok()?;
            let off = be32(d, p + 4)? as usize;
            let sz = be32(d, p + 8)? as usize;
            if off.checked_add(sz)? <= d.len() {
                tags.push((sig, off, sz));
            }
        }
        let tag = |s: &[u8; 4]| tags.iter().find(|t| &t.0 == s).map(|t| &d[t.1..t.1 + t.2]);
        // Prefer LUT-based A2B (perceptual, then relative colorimetric).
        let order: [&[u8; 4]; 2] = if std::env::var("MUCRAFT_ICC_PERCEPTUAL").is_ok() { [b"A2B0", b"A2B1"] } else { [b"A2B1", b"A2B0"] };
        for t in order {
            if let Some(td) = tag(t) {
                if let Some(l) = parse_lut(td, pcs_lab) {
                    if l.a_curves.len() == n || l.a_curves.is_empty() {
                        let mut p = IccProfile { n, space, kind: Kind::Lut(l), bp: [0.0; 3] };
                        // Output-class profiles (CMYK etc.): darkest colour = full ink.
                        if n >= 3 && &space != b"RGB " && &space != b"Lab " && &space != b"XYZ " {
                            let full = [1f32; 8];
                            let bp = p.eval_xyz(&full[..n]);
                            if bp[1] > 0.0 && bp[1] < 0.5 {
                                p.bp = bp;
                            }
                        }
                        return Some(p);
                    }
                }
            }
        }
        if n == 1 {
            let c = parse_curve(tag(b"kTRC")?, 0)?.0;
            return Some(IccProfile { n, space, kind: Kind::GrayTrc(c), bp: [0.0; 3] });
        }
        if &space == b"RGB " {
            let xyz = |s: &[u8; 4]| -> Option<[f32; 3]> {
                let t = tag(s)?;
                Some([s15(t, 8)?, s15(t, 12)?, s15(t, 16)?])
            };
            let (r, g, b) = (xyz(b"rXYZ")?, xyz(b"gXYZ")?, xyz(b"bXYZ")?);
            let trc = [parse_curve(tag(b"rTRC")?, 0)?.0, parse_curve(tag(b"gTRC")?, 0)?.0, parse_curve(tag(b"bTRC")?, 0)?.0];
            let m = [[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]];
            return Some(IccProfile { n, space, kind: Kind::MatrixTrc { trc, m }, bp: [0.0; 3] });
        }
        None
    }

    /// Device components (0..1) to D50 XYZ.
    fn eval_xyz(&self, c: &[f32]) -> [f32; 3] {
        let g = |i: usize| c.get(i).copied().unwrap_or(0.0);
        match &self.kind {
            Kind::GrayTrc(curve) => {
                let y = curve.eval(g(0));
                [0.9642 * y, y, 0.8249 * y]
            }
            Kind::MatrixTrc { trc, m } => {
                let lin = [trc[0].eval(g(0)), trc[1].eval(g(1)), trc[2].eval(g(2))];
                [
                    m[0][0] * lin[0] + m[0][1] * lin[1] + m[0][2] * lin[2],
                    m[1][0] * lin[0] + m[1][1] * lin[1] + m[1][2] * lin[2],
                    m[2][0] * lin[0] + m[2][1] * lin[1] + m[2][2] * lin[2],
                ]
            }
            Kind::Lut(l) => {
                let mut v = [0f32; 8];
                for i in 0..self.n.min(8) {
                    v[i] = g(i).clamp(0.0, 1.0);
                }
                l.eval(&v[..self.n.min(8)])
            }
        }
    }

    /// Exact (unsampled) device-to-sRGB evaluation; inputs in 0..1.
    /// Uses relative colorimetric intent with black point compensation.
    pub fn eval(&self, c: &[f32]) -> [f32; 3] {
        let xyz = self.eval_xyz(c);
        let xyz = if self.bp[1] > 0.0 { bpc(xyz, &self.bp) } else { xyz };
        xyz_to_srgb(xyz[0], xyz[1], xyz[2])
    }
}

/// A profile sampled on a regular grid for fast conversion.
#[derive(Debug)]
pub struct IccTransform {
    pub n: usize,
    /// Nodes of the table along each component (0: there is none).
    grid: usize,
    /// sRGB values (0..1) per grid node, when they are all that is known.
    samples: Vec<[f32; 3]>,
    profile: IccProfile,
    /// For profiles of curves and a matrix: the curves of 8-bit values, and
    /// the matrix to linear sRGB. Made when images need them.
    quick: OnceLock<Option<Box<Quick>>>,
    /// sRGB values per grid node for images, 1/4096 each. Made when images
    /// need them.
    fixed: OnceLock<Vec<[i16; 4]>>,
    srgb: OnceLock<bool>,
    even: OnceLock<bool>,
}

#[derive(Debug)]
struct Quick {
    /// What each value of each component adds to linear sRGB, in steps of
    /// 1/256 of those of `encode`.
    light: [[[i32; 4]; 256]; 3],
    encode: &'static [u8],
}

/// sRGB values of linear light, in steps of 1/16383.
fn encode_table() -> &'static [u8] {
    static T: OnceLock<Vec<u8>> = OnceLock::new();
    T.get_or_init(|| (0..16384).map(|i| (gamma(i as f32 / 16383.0) * 255.0 + 0.5) as u8).collect())
}

/// The matrix that adapts XYZ from one white to D50 (Bradford).
fn adapt(white: [f32; 3]) -> [[f32; 3]; 3] {
    const B: [[f32; 3]; 3] = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
    const I: [[f32; 3]; 3] = [[0.986_992_9, -0.147_054_3, 0.159_962_7], [0.432_305_3, 0.518_360_3, 0.049_291_2], [-0.008_528_7, 0.040_042_8, 0.968_486_7]];
    let cone = |w: [f32; 3]| B.map(|r| r[0] * w[0] + r[1] * w[1] + r[2] * w[2]);
    let (from, to) = (cone(white), cone(D50));
    let k: [f32; 3] = std::array::from_fn(|i| if from[i].abs() > 1e-6 { to[i] / from[i] } else { 1.0 });
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|c| I[i][c] * k[c] * B[c][j]).sum()))
}

impl IccTransform {
    pub fn new(profile: IccProfile) -> Option<Arc<IccTransform>> {
        let n = profile.n;
        // Curves and a matrix are worked out as they are.
        let grid = match (&profile.kind, n) {
            (Kind::MatrixTrc { .. }, _) => 0,
            (_, 1) => 256usize,
            (_, 2 | 3) => 33,
            (_, 4) => 17,
            _ => 0,
        };
        Some(Arc::new(IccTransform { n, grid, samples: Vec::new(), profile, quick: OnceLock::new(), fixed: OnceLock::new(), srgb: OnceLock::new(), even: OnceLock::new() }))
    }

    /// A calibrated colour space (CalRGB): the exponents of its components,
    /// what each gives in XYZ, and its white.
    pub fn calibrated_rgb(gamma: [f32; 3], xyz: [f32; 9], white: [f32; 3]) -> Option<Arc<IccTransform>> {
        let a = adapt(white);
        let m = std::array::from_fn(|i| std::array::from_fn(|c| (0..3).map(|k| a[i][k] * xyz[3 * c + k]).sum()));
        let trc = gamma.map(|g| if (g - 1.0).abs() < 1e-4 { Curve::Identity } else { Curve::Gamma(g.clamp(0.01, 100.0)) });
        IccTransform::new(IccProfile { n: 3, space: *b"RGB ", kind: Kind::MatrixTrc { trc, m }, bp: [0.0; 3] })
    }

    /// CalGray, by its exponent.
    pub fn calibrated_gray(gamma: f32) -> Option<Arc<IccTransform>> {
        IccTransform::new(IccProfile { n: 1, space: *b"GRAY", kind: Kind::GrayTrc(Curve::Gamma(gamma.clamp(0.01, 100.0))), bp: [0.0; 3] })
    }

    fn quick(&self) -> Option<&Quick> {
        self.quick
            .get_or_init(|| {
                let Kind::MatrixTrc { trc, m } = &self.profile.kind else { return None };
                if self.profile.bp[1] > 0.0 {
                    return None;
                }
                // The columns of the matrix to linear sRGB.
                let s = [[3.133_856, -1.616_866_7, -0.490_614_6], [-0.978_768_4, 1.916_141_5, 0.033_454], [0.071_945_3, -0.228_991_4, 1.405_242_7f32]];
                let to: [[f32; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|c| (0..3).map(|k| s[i][k] * m[k][c]).sum()));
                let light = std::array::from_fn(|c| {
                    std::array::from_fn(|v| {
                        let l = trc[c].eval(v as f32 / 255.0) * 16383.0 * 256.0;
                        [to[0][c] * l, to[1][c] * l, to[2][c] * l, 0.0].map(|v| v.round().clamp(-5e8, 5e8) as i32)
                    })
                });
                Some(Box::new(Quick { light, encode: encode_table() }))
            })
            .as_deref()
    }

    pub fn from_bytes(d: &[u8]) -> Option<Arc<IccTransform>> {
        IccTransform::new(IccProfile::parse(d)?)
    }

    /// Device components (0..1) to sRGB (0..1).
    pub fn to_rgb(&self, c: &[f32]) -> [f32; 3] {
        let n = self.n;
        if self.samples.is_empty() {
            return self.profile.eval(c);
        }
        let g = self.grid;
        let mut base = [0usize; 4];
        let mut frac = [0f32; 4];
        for i in 0..n {
            let p = c.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0) * (g - 1) as f32;
            let b = (p as usize).min(g - 2);
            base[i] = b;
            frac[i] = p - b as f32;
        }
        let mut out = [0f32; 3];
        for corner in 0..(1usize << n) {
            let mut w = 1f32;
            let mut idx = 0usize;
            for i in 0..n {
                let hi = corner >> i & 1 == 1;
                w *= if hi { frac[i] } else { 1.0 - frac[i] };
                idx = idx * g + base[i] + hi as usize;
            }
            if w == 0.0 {
                continue;
            }
            let s = self.samples[idx];
            out[0] += w * s[0];
            out[1] += w * s[1];
            out[2] += w * s[2];
        }
        out.map(|v| v.clamp(0.0, 1.0))
    }

    /// `N` components between `N` + 1 nodes of the grid: the way to the
    /// farthest one goes along the one with the largest share first.
    #[inline(always)]
    fn between<const N: usize>(s: &[[i16; 4]], g: u32, c: &[u8; N]) -> [u8; 3] {
        let (mut at, mut step) = (0, 1);
        // Shares above steps, so that both are sorted at once.
        let mut ways = [0u64; N];
        for i in (0..N).rev() {
            let p = c[i] as u32 * (g - 1);
            let base = (p / 255).min(g - 2);
            at += base * step;
            ways[i] = ((p - base * 255) as u64) << 32 | step as u64;
            step *= g;
        }
        let mut order = |i: usize, j: usize| (ways[i], ways[j]) = (ways[i].max(ways[j]), ways[i].min(ways[j]));
        if N == 4 {
            order(0, 1);
            order(2, 3);
            order(0, 2);
            order(1, 3);
            order(1, 2);
        } else {
            order(0, 1);
            order(1, 2);
            order(0, 1);
        }
        let mut left = 255;
        let mut sum = [0i32; 4];
        for k in 0..=N {
            let (share, step) = ways.get(k).map_or((0, 0), |w| ((w >> 32) as i32, *w as u32));
            let v = &s[at as usize];
            for k in 0..4 {
                sum[k] += v[k] as i32 * (left - share);
            }
            left = share;
            at += step;
        }
        // Of 255 * 4096.
        [sum[0], sum[1], sum[2]].map(|v| ((v + 2048) >> 12).clamp(0, 255) as u8)
    }

    fn fixed(&self) -> &[[i16; 4]] {
        self.fixed.get_or_init(|| {
            let f = |v: f32| (v * 4096.0).round().clamp(-32768.0, 32767.0) as i16;
            let f = |v: [f32; 3]| [f(v[0]), f(v[1]), f(v[2]), 0];
            if !self.samples.is_empty() {
                return self.samples.iter().map(|v| f(*v)).collect();
            }
            let node = |mut i: usize| {
                let mut c = [0f32; 4];
                for k in (0..self.n).rev() {
                    c[k] = (i % self.grid) as f32 / (self.grid - 1) as f32;
                    i /= self.grid;
                }
                f(self.profile.eval(&c[..self.n]))
            };
            (0..self.grid.pow(self.n as u32)).map(node).collect()
        })
    }

    pub fn to_rgb8(&self, c: &[u8]) -> [u8; 3] {
        if self.grid > 0 {
            if let (1, Some(v)) = (self.n, c.first()) {
                let v = self.fixed()[*v as usize];
                return [v[0], v[1], v[2]].map(|v| ((v as i32 * 255 + 2048) >> 12).clamp(0, 255) as u8);
            }
            if let (4, Some(c)) = (self.n, c.first_chunk()) {
                return Self::between::<4>(self.fixed(), self.grid as u32, c);
            }
            if let (3, Some(c)) = (self.n, c.first_chunk()) {
                return Self::between::<3>(self.fixed(), self.grid as u32, c);
            }
        }
        if let (Some(q), Some(c)) = (self.quick(), c.first_chunk()) {
            return q.of(c);
        }
        let mut f = [0f32; 4];
        for i in 0..self.n.min(4) {
            f[i] = c[i] as f32 / 255.0;
        }
        let v = self.to_rgb(&f[..self.n.min(4)]);
        [(v[0] * 255.0 + 0.5) as u8, (v[1] * 255.0 + 0.5) as u8, (v[2] * 255.0 + 0.5) as u8]
    }

    /// The colours of pixels of `n` bytes, three bytes each.
    pub fn row(&self, px: &[u8], n: usize, out: &mut [u8]) {
        /// Pixels that are like the one before them have its colour.
        #[inline(always)]
        fn each<const N: usize>(px: &[u8], out: &mut [u8], f: impl Fn(&[u8; N]) -> [u8; 3]) {
            let mut last = None;
            for (o, p) in out.as_chunks_mut::<3>().0.iter_mut().zip(px.as_chunks::<N>().0) {
                *o = match last {
                    Some((q, c)) if q == p => c,
                    _ => f(p),
                };
                last = Some((p, *o));
            }
        }
        match (n, self.grid == 0, self.quick()) {
            _ if n != self.n => px.chunks_exact(n).zip(out.chunks_exact_mut(3)).for_each(|(p, o)| o.copy_from_slice(&self.to_rgb8(p))),
            (3, _, Some(q)) => each::<3>(px, out, |p| q.of(p)),
            (3, false, _) => {
                let s = self.fixed();
                each::<3>(px, out, |p| Self::between(s, self.grid as u32, p));
            }
            (4, false, _) => {
                let s = self.fixed();
                each::<4>(px, out, |p| Self::between(s, self.grid as u32, p));
            }
            _ => px.chunks_exact(n).zip(out.chunks_exact_mut(3)).for_each(|(p, o)| o.copy_from_slice(&self.to_rgb8(p))),
        }
    }

    /// Whether the mean of samples has about the mean of their colours: from
    /// none to all of each component, and of all of them, colours change
    /// evenly.
    pub fn is_even(&self) -> bool {
        *self.even.get_or_init(|| {
            let at = |set: usize, v: u8| {
                let mut c = [0; 8];
                (0..self.n.min(8)).filter(|i| set >> i & 1 == 1).for_each(|i| c[i] = v);
                self.to_rgb8(&c[..self.n.min(8)]).map(|v| v as i32)
            };
            let sets = (0..self.n.min(8)).map(|i| 1 << i).chain([(1 << self.n.min(8)) - 1]);
            sets.into_iter().all(|set| {
                let (a, b) = (at(set, 0), at(set, 255));
                (1..8).all(|k| {
                    let v = at(set, (k * 255 / 8) as u8);
                    (0..3).all(|i| (v[i] - (a[i] * (8 - k) + b[i] * k) / 8).abs() <= 32)
                })
            })
        })
    }

    /// Three components that are sRGB already, to within one level.
    pub fn is_srgb(&self) -> bool {
        *self.srgb.get_or_init(|| {
            let same = |c: [u8; 3]| self.to_rgb8(&c).iter().zip(c).all(|(a, b)| a.abs_diff(b) <= 1);
            self.n == 3 && (0..=255).all(|v| same([v; 3])) && (0..512).all(|i| same([i >> 6, i >> 3 & 7, i & 7].map(|v| (v * 255 / 7) as u8)))
        })
    }
}

impl Quick {
    #[inline(always)]
    fn of(&self, c: &[u8; 3]) -> [u8; 3] {
        let (r, g, b) = (&self.light[0][c[0] as usize], &self.light[1][c[1] as usize], &self.light[2][c[2] as usize]);
        std::array::from_fn(|i| self.encode[((r[i] + g[i] + b[i] + 128) >> 8).clamp(0, 16383) as usize & 16383])
    }
}

/// What DeviceCMYK looks like: the profile that `$MUCRAFT_CMYK_ICC` names,
/// else the printing of American magazines (SWOP), as other viewers have it.
/// `tools/mkcmyk.py` made the table from its measurements.
pub fn default_cmyk() -> &'static Arc<IccTransform> {
    static P: OnceLock<Arc<IccTransform>> = OnceLock::new();
    P.get_or_init(|| {
        let own = std::env::var("MUCRAFT_CMYK_ICC").ok().and_then(|p| std::fs::read(p).ok());
        if let Some(t) = own.and_then(|d| IccTransform::from_bytes(&d)).filter(|t| t.n == 4) {
            return t;
        }
        let samples = include_bytes!("cmyk.bin").as_chunks::<6>().0.iter().map(|v| std::array::from_fn(|i| i16::from_le_bytes([v[2 * i], v[2 * i + 1]]) as f32 / 4096.0)).collect();
        let profile = IccProfile { n: 4, space: *b"CMYK", kind: Kind::GrayTrc(Curve::Identity), bp: [0.0; 3] };
        Arc::new(IccTransform { n: 4, grid: 9, samples, profile, quick: OnceLock::new(), fixed: OnceLock::new(), srgb: OnceLock::new(), even: OnceLock::new() })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_profile_is_near_identity() {
        let Ok(d) = std::fs::read("/usr/share/color/icc/ghostscript/srgb.icc") else { return };
        let t = IccTransform::from_bytes(&d).unwrap();
        for c in [[0.0, 0.0, 0.0], [1.0, 1.0, 1.0], [0.5, 0.2, 0.9], [1.0, 0.0, 0.0]] {
            let v = t.to_rgb(&c);
            for k in 0..3 {
                assert!((v[k] - c[k]).abs() < 0.02, "{c:?} -> {v:?}");
            }
        }
    }

    #[test]
    fn inks() {
        let t = default_cmyk();
        assert_eq!(t.to_rgb8(&[0; 4]), [255; 3]);
        for (inks, rgb) in [([0, 0, 0, 255], [33, 31, 32]), ([255, 0, 0, 0], [0, 174, 239]), ([0, 255, 0, 0], [236, 0, 140]), ([0, 0, 255, 0], [255, 242, 0]), ([255, 255, 255, 255], [0; 3]), ([100, 40, 200, 30], [151, 169, 91])] {
            let (a, b) = (t.to_rgb8(&inks), t.to_rgb(&inks.map(|v| v as f32 / 255.0)));
            assert!((0..3).all(|k| a[k].abs_diff(rgb[k]) <= 3), "{inks:?}: {a:?}");
            assert!((0..3).all(|k| (a[k] as f32 - b[k] * 255.0).abs() < 6.0), "{inks:?}: {a:?} {b:?}");
        }
    }
}
