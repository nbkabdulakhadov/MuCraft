//! SVG filter effects (Filter Effects Module Level 1) on premultiplied RGBA
//! float buffers: feGaussianBlur, feOffset, feFlood, feColorMatrix,
//! feComposite, feMerge, feBlend, feDropShadow, feMorphology,
//! feComponentTransfer, feTile, feImage (data URIs), feConvolveMatrix,
//! feTurbulence, feDiffuseLighting and feSpecularLighting (distant, point
//! and spot lights), with named results, primitive subregions,
//! BackgroundImage inputs and `color-interpolation-filters` (linearRGB by
//! default).

use super::xml::Element;
use crate::geom::{Matrix, Rect};

/// Premultiplied RGBA pixels (0..1), row-major.
#[derive(Clone)]
pub struct Buf {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[f32; 4]>,
}

impl Buf {
    pub fn new(w: usize, h: usize) -> Buf {
        Buf { w, h, px: vec![[0.0; 4]; w * h] }
    }

    pub fn from_rgba8(w: usize, h: usize, data: &[u8]) -> Buf {
        let px = data.chunks_exact(4).map(|p| [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0, p[3] as f32 / 255.0]).collect();
        Buf { w, h, px }
    }

    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        for p in &self.px {
            let a = p[3].clamp(0.0, 1.0);
            for c in &p[..3] {
                out.push((c.clamp(0.0, a) * 255.0 + 0.5) as u8);
            }
            out.push((a * 255.0 + 0.5) as u8);
        }
        out
    }

    fn map(&self, f: impl Fn([f32; 4]) -> [f32; 4]) -> Buf {
        Buf { w: self.w, h: self.h, px: self.px.iter().map(|&p| f(p)).collect() }
    }

    fn get(&self, x: i64, y: i64) -> [f32; 4] {
        if x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 {
            [0.0; 4]
        } else {
            self.px[y as usize * self.w + x as usize]
        }
    }
}

fn unpremul(p: [f32; 4]) -> [f32; 4] {
    if p[3] <= 0.0 {
        [0.0; 4]
    } else {
        [p[0] / p[3], p[1] / p[3], p[2] / p[3], p[3]]
    }
}

fn premul(p: [f32; 4]) -> [f32; 4] {
    let a = p[3].clamp(0.0, 1.0);
    [p[0].clamp(0.0, 1.0) * a, p[1].clamp(0.0, 1.0) * a, p[2].clamp(0.0, 1.0) * a, a]
}

fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn convert(b: &Buf, linear: bool) -> Buf {
    let f = if linear { to_linear } else { to_srgb };
    b.map(|p| {
        let u = unpremul(p);
        premul([f(u[0]), f(u[1]), f(u[2]), u[3]])
    })
}

/// Geometry shared by the primitives.
pub struct FilterGeom {
    /// User space -> buffer pixels.
    pub to_px: Matrix,
    /// Bounding box of the filtered element (user space).
    pub bbox: Rect,
    /// The filter region (user space).
    pub region: Rect,
    /// Primitive lengths are bounding-box fractions.
    pub primitive_bbox_units: bool,
}

impl FilterGeom {
    /// Scale of user lengths along x and y in pixels.
    fn scale(&self) -> (f32, f32) {
        let m = &self.to_px;
        ((m.a * m.a + m.b * m.b).sqrt(), (m.c * m.c + m.d * m.d).sqrt())
    }

    /// A primitive length in pixels (x or y axis).
    fn len(&self, v: f32, y: bool) -> f32 {
        let (sx, sy) = self.scale();
        let u = if self.primitive_bbox_units { v * if y { self.bbox.height() } else { self.bbox.width() } } else { v };
        u * if y { sy } else { sx }
    }
}

fn num_list(s: &str) -> Vec<f32> {
    s.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).filter_map(|t| t.parse().ok()).collect()
}

fn attr_num(e: &Element, a: &str, d: f32) -> f32 {
    e.attr(a).and_then(|v| v.trim().parse().ok()).unwrap_or(d)
}

/// A property given as an attribute or in `style`.
fn prop<'a>(e: &'a Element, name: &str) -> Option<String> {
    if let Some(st) = e.attr("style") {
        for d in st.split(';') {
            if let Some((k, v)) = d.split_once(':') {
                if k.trim() == name {
                    return Some(v.trim().to_string());
                }
            }
        }
    }
    e.attr(name).map(|s| s.to_string())
}

/// Box blur of `size` along x (`horizontal`) or y with the window offset
/// so it spans [-left, size-1-left].
fn box_blur(b: &Buf, size: usize, left: usize, horizontal: bool) -> Buf {
    if size <= 1 {
        return b.clone();
    }
    let (w, h) = (b.w, b.h);
    let mut out = Buf::new(w, h);
    let inv = 1.0 / size as f32;
    let (n, lines) = if horizontal { (w, h) } else { (h, w) };
    let idx = |line: usize, i: usize| if horizontal { line * w + i } else { i * w + line };
    for line in 0..lines {
        let mut acc = [0f32; 4];
        // Window for output i covers input i-left ..= i-left+size-1.
        for k in 0..size.min(n + left) {
            let src = k as i64 - left as i64;
            if src >= 0 && (src as usize) < n {
                let p = b.px[idx(line, src as usize)];
                for c in 0..4 {
                    acc[c] += p[c];
                }
            }
        }
        for i in 0..n {
            let o = &mut out.px[idx(line, i)];
            for c in 0..4 {
                o[c] = acc[c] * inv;
            }
            // Slide: remove i-left, add i-left+size.
            let rem = i as i64 - left as i64;
            if rem >= 0 && (rem as usize) < n {
                let p = b.px[idx(line, rem as usize)];
                for c in 0..4 {
                    acc[c] -= p[c];
                }
            }
            let add = i as i64 - left as i64 + size as i64;
            if add >= 0 && (add as usize) < n {
                let p = b.px[idx(line, add as usize)];
                for c in 0..4 {
                    acc[c] += p[c];
                }
            }
        }
    }
    out
}

/// Gaussian blur approximated by three box blurs (the filter spec's method).
fn gaussian(b: &Buf, sx: f32, sy: f32) -> Buf {
    let mut out = b.clone();
    for (s, horizontal) in [(sx, true), (sy, false)] {
        if s <= 0.0 {
            continue;
        }
        if s < 2.0 {
            // Small deviations: a direct kernel is more accurate.
            out = direct_gaussian(&out, s, horizontal);
            continue;
        }
        let d = (s * 3.0 * (2.0 * std::f32::consts::PI).sqrt() / 4.0 + 0.5).floor() as usize;
        if d % 2 == 1 {
            for _ in 0..3 {
                out = box_blur(&out, d, d / 2, horizontal);
            }
        } else {
            out = box_blur(&out, d, d / 2, horizontal);
            out = box_blur(&out, d, d / 2 - 1, horizontal);
            out = box_blur(&out, d + 1, d / 2, horizontal);
        }
    }
    out
}

fn direct_gaussian(b: &Buf, s: f32, horizontal: bool) -> Buf {
    let r = (s * 3.0).ceil() as i64;
    let k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * s * s)).exp()).collect();
    let sum: f32 = k.iter().sum();
    let mut out = Buf::new(b.w, b.h);
    for y in 0..b.h as i64 {
        for x in 0..b.w as i64 {
            let mut acc = [0f32; 4];
            for (i, kv) in (-r..=r).zip(&k) {
                let p = if horizontal { b.get(x + i, y) } else { b.get(x, y + i) };
                for c in 0..4 {
                    acc[c] += p[c] * kv;
                }
            }
            out.px[y as usize * b.w + x as usize] = acc.map(|v| v / sum);
        }
    }
    out
}

fn offset(b: &Buf, dx: f32, dy: f32) -> Buf {
    let (dx, dy) = (dx.round() as i64, dy.round() as i64);
    let mut out = Buf::new(b.w, b.h);
    for y in 0..b.h as i64 {
        for x in 0..b.w as i64 {
            out.px[y as usize * b.w + x as usize] = b.get(x - dx, y - dy);
        }
    }
    out
}

fn composite(a: &Buf, b: &Buf, op: &str, k: [f32; 4]) -> Buf {
    let mut out = Buf::new(a.w, a.h);
    for i in 0..a.px.len() {
        let (p, q) = (a.px[i], b.px[i]);
        let (pa, qa) = (p[3], q[3]);
        out.px[i] = match op {
            "in" => p.map(|c| c * qa),
            "out" => p.map(|c| c * (1.0 - qa)),
            "atop" => [0, 1, 2, 3].map(|c| p[c] * qa + q[c] * (1.0 - pa)),
            "xor" => [0, 1, 2, 3].map(|c| p[c] * (1.0 - qa) + q[c] * (1.0 - pa)),
            "arithmetic" => {
                let mut r = [0, 1, 2, 3].map(|c| (k[0] * p[c] * q[c] + k[1] * p[c] + k[2] * q[c] + k[3]).clamp(0.0, 1.0));
                for c in 0..3 {
                    r[c] = r[c].min(r[3]);
                }
                r
            }
            _ => [0, 1, 2, 3].map(|c| p[c] + q[c] * (1.0 - pa)),
        };
    }
    out
}

fn blend(top: &Buf, bottom: &Buf, mode: &str) -> Buf {
    let mut out = Buf::new(top.w, top.h);
    for i in 0..top.px.len() {
        let (cs, cb) = (top.px[i], bottom.px[i]);
        let (qs, qb) = (cs[3], cb[3]);
        let mut r = [0f32; 4];
        r[3] = qs + qb - qs * qb;
        for c in 0..3 {
            // Premultiplied separable blending (Compositing and Blending §5).
            let (s, b) = (cs[c], cb[c]);
            let mixed = match mode {
                "multiply" => s * b,
                "screen" => s * qb + b * qs - s * b,
                "darken" => (s * qb).min(b * qs),
                "lighten" => (s * qb).max(b * qs),
                "difference" => (s * qb - b * qs).abs(),
                _ => s * qb,
            };
            r[c] = mixed + s * (1.0 - qb) + b * (1.0 - qs);
            if mode == "screen" {
                r[c] = s + b - s * b;
            }
        }
        out.px[i] = r;
    }
    out
}

fn color_matrix(b: &Buf, e: &Element) -> Buf {
    let kind = e.attr("type").unwrap_or("matrix");
    let vals = e.attr("values").map(num_list).unwrap_or_default();
    let m: [f32; 20] = match kind {
        "saturate" => {
            let s = vals.first().copied().unwrap_or(1.0);
            [
                0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s, 0.0, 0.0,
                0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s, 0.0, 0.0,
                0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s, 0.0, 0.0,
                0.0, 0.0, 0.0, 1.0, 0.0,
            ]
        }
        "hueRotate" => {
            let a = vals.first().copied().unwrap_or(0.0).to_radians();
            let (c, s) = (a.cos(), a.sin());
            [
                0.213 + c * 0.787 - s * 0.213, 0.715 - c * 0.715 - s * 0.715, 0.072 - c * 0.072 + s * 0.928, 0.0, 0.0,
                0.213 - c * 0.213 + s * 0.143, 0.715 + c * 0.285 + s * 0.140, 0.072 - c * 0.072 - s * 0.283, 0.0, 0.0,
                0.213 - c * 0.213 - s * 0.787, 0.715 - c * 0.715 + s * 0.715, 0.072 + c * 0.928 + s * 0.072, 0.0, 0.0,
                0.0, 0.0, 0.0, 1.0, 0.0,
            ]
        }
        "luminanceToAlpha" => [
            0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.2125, 0.7154, 0.0721, 0.0, 0.0,
        ],
        _ if vals.len() == 20 => vals.clone().try_into().unwrap(),
        _ => return b.clone(),
    };
    b.map(|p| {
        let u = unpremul(p);
        let r = [0, 1, 2, 3].map(|row| m[row * 5] * u[0] + m[row * 5 + 1] * u[1] + m[row * 5 + 2] * u[2] + m[row * 5 + 3] * u[3] + m[row * 5 + 4]);
        premul(r)
    })
}

fn component_transfer(b: &Buf, e: &Element) -> Buf {
    let mut funcs: [Option<Box<dyn Fn(f32) -> f32>>; 4] = [None, None, None, None];
    for f in e.elements() {
        let ch = match f.tag() {
            "feFuncR" => 0,
            "feFuncG" => 1,
            "feFuncB" => 2,
            "feFuncA" => 3,
            _ => continue,
        };
        let table = f.attr("tableValues").map(num_list).unwrap_or_default();
        let (slope, intercept) = (attr_num(f, "slope", 1.0), attr_num(f, "intercept", 0.0));
        let (amp, exp, off) = (attr_num(f, "amplitude", 1.0), attr_num(f, "exponent", 1.0), attr_num(f, "offset", 0.0));
        let func: Box<dyn Fn(f32) -> f32> = match f.attr("type").unwrap_or("identity") {
            "table" if !table.is_empty() => Box::new(move |c: f32| {
                let n = table.len() - 1;
                if n == 0 {
                    return table[0];
                }
                let k = ((c * n as f32).floor() as usize).min(n - 1);
                table[k] + (c - k as f32 / n as f32) * n as f32 * (table[k + 1] - table[k])
            }),
            "discrete" if !table.is_empty() => Box::new(move |c: f32| {
                let n = table.len();
                table[((c * n as f32).floor() as usize).min(n - 1)]
            }),
            "linear" => Box::new(move |c: f32| slope * c + intercept),
            "gamma" => Box::new(move |c: f32| amp * c.powf(exp) + off),
            _ => continue,
        };
        funcs[ch] = Some(func);
    }
    b.map(|p| {
        let u = unpremul(p);
        let r = [0, 1, 2, 3].map(|c| match &funcs[c] {
            Some(f) => f(u[c]).clamp(0.0, 1.0),
            None => u[c],
        });
        premul(r)
    })
}

/// Erosion/dilation: separable min/max over a (2r+1) window, computed per
/// line with a monotonic deque (linear in the image size).
fn morphology(b: &Buf, rx: usize, ry: usize, dilate: bool) -> Buf {
    let pass = |src: &Buf, r: usize, horizontal: bool| -> Buf {
        let (w, h) = (src.w, src.h);
        let mut out = Buf::new(w, h);
        let (n, lines) = if horizontal { (w, h) } else { (h, w) };
        let idx = |line: usize, i: usize| if horizontal { line * w + i } else { i * w + line };
        let better = |a: f32, b: f32| if dilate { a >= b } else { a <= b };
        let mut dq: std::collections::VecDeque<(i64, f32)> = std::collections::VecDeque::new();
        for line in 0..lines {
            for c in 0..4 {
                dq.clear();
                // Outside the image counts as transparent black.
                let val = |i: i64| -> f32 {
                    if i < 0 || i >= n as i64 {
                        0.0
                    } else {
                        src.px[idx(line, i as usize)][c]
                    }
                };
                let mut next = -(r as i64);
                for i in 0..n as i64 {
                    while next <= i + r as i64 {
                        let v = val(next);
                        while dq.back().map(|&(_, bv)| better(v, bv)).unwrap_or(false) {
                            dq.pop_back();
                        }
                        dq.push_back((next, v));
                        next += 1;
                    }
                    while dq.front().map(|&(j, _)| j < i - r as i64).unwrap_or(false) {
                        dq.pop_front();
                    }
                    out.px[idx(line, i as usize)][c] = dq.front().map(|&(_, v)| v).unwrap_or(0.0);
                }
            }
        }
        out
    };
    let t = if rx > 0 { pass(b, rx, true) } else { b.clone() };
    if ry > 0 {
        pass(&t, ry, false)
    } else {
        t
    }
}

fn convolve(b: &Buf, e: &Element) -> Buf {
    let order = e.attr("order").map(num_list).unwrap_or_default();
    let (ox, oy) = (order.first().copied().unwrap_or(3.0) as usize, order.get(1).or(order.first()).copied().unwrap_or(3.0) as usize);
    let kernel = e.attr("kernelMatrix").map(num_list).unwrap_or_default();
    if ox == 0 || oy == 0 || ox > 32 || oy > 32 || kernel.len() != ox * oy || b.w * b.h * ox * oy > 400_000_000 {
        return b.clone();
    }
    let sum: f32 = kernel.iter().sum();
    let divisor = e.attr("divisor").and_then(|v| v.trim().parse::<f32>().ok()).filter(|d| *d != 0.0).unwrap_or(if sum == 0.0 { 1.0 } else { sum });
    let bias = attr_num(e, "bias", 0.0);
    let tx = attr_num(e, "targetX", (ox / 2) as f32) as i64;
    let ty = attr_num(e, "targetY", (oy / 2) as f32) as i64;
    let preserve_alpha = e.attr("preserveAlpha") == Some("true");
    let mut out = Buf::new(b.w, b.h);
    for y in 0..b.h as i64 {
        for x in 0..b.w as i64 {
            let mut acc = [0f32; 4];
            for j in 0..oy as i64 {
                for i in 0..ox as i64 {
                    // The kernel is rotated by 180 degrees.
                    let kv = kernel[(oy as i64 - 1 - j) as usize * ox + (ox as i64 - 1 - i) as usize];
                    let p = b.get(x - tx + i, y - ty + j);
                    for c in 0..4 {
                        acc[c] += p[c] * kv;
                    }
                }
            }
            let src = b.get(x, y);
            let mut r = acc.map(|v| v / divisor + bias);
            if preserve_alpha {
                r[3] = src[3];
            }
            r[3] = r[3].clamp(0.0, 1.0);
            for c in 0..3 {
                r[c] = r[c].clamp(0.0, r[3]);
            }
            out.px[y as usize * b.w + x as usize] = r;
        }
    }
    out
}

/// feTurbulence: the reference Perlin-noise algorithm of the filter spec.
struct Turbulence {
    lattice: [usize; 514],
    gradient: [[[f32; 2]; 514]; 4],
}

impl Turbulence {
    fn new(seed: f32) -> Turbulence {
        const RAND_M: i64 = 2147483647;
        const RAND_A: i64 = 16807;
        const RAND_Q: i64 = 127773;
        const RAND_R: i64 = 2836;
        let mut s = seed.round() as i64;
        if s <= 0 {
            s = -(s % (RAND_M - 1)) + 1;
        }
        if s > RAND_M - 1 {
            s = RAND_M - 1;
        }
        let mut random = || {
            s = RAND_A * (s % RAND_Q) - RAND_R * (s / RAND_Q);
            if s <= 0 {
                s += RAND_M;
            }
            s
        };
        let mut t = Turbulence { lattice: [0; 514], gradient: [[[0.0; 2]; 514]; 4] };
        for k in 0..4 {
            for i in 0..256 {
                t.lattice[i] = i;
                for j in 0..2 {
                    t.gradient[k][i][j] = ((random() % 512) - 256) as f32 / 256.0;
                }
                let g = t.gradient[k][i];
                let n = (g[0] * g[0] + g[1] * g[1]).sqrt();
                if n > 0.0 {
                    t.gradient[k][i] = [g[0] / n, g[1] / n];
                }
            }
        }
        for i in (1..256).rev() {
            let j = (random() % 256) as usize;
            t.lattice.swap(i, j);
        }
        for i in 0..258 {
            t.lattice[256 + i] = t.lattice[i];
            for k in 0..4 {
                t.gradient[k][256 + i] = t.gradient[k][i];
            }
        }
        t
    }

    fn noise2(&self, ch: usize, vx: f32, vy: f32, stitch: Option<(i64, i64, i64, i64)>) -> f32 {
        let s_curve = |t: f32| t * t * (3.0 - 2.0 * t);
        let t = vx + 4096.0;
        let (mut bx0, rx0) = ((t as i64) & 0xff, t - t.floor());
        let mut bx1 = (bx0 + 1) & 0xff;
        let rx1 = rx0 - 1.0;
        let t = vy + 4096.0;
        let (mut by0, ry0) = ((t as i64) & 0xff, t - t.floor());
        let mut by1 = (by0 + 1) & 0xff;
        let ry1 = ry0 - 1.0;
        if let Some((w, h, wrap_x, wrap_y)) = stitch {
            if bx0 >= wrap_x {
                bx0 -= w;
            }
            if bx1 >= wrap_x {
                bx1 -= w;
            }
            if by0 >= wrap_y {
                by0 -= h;
            }
            if by1 >= wrap_y {
                by1 -= h;
            }
        }
        let (bx0, bx1, by0, by1) = ((bx0 & 0xff) as usize, (bx1 & 0xff) as usize, (by0 & 0xff) as usize, (by1 & 0xff) as usize);
        let i = self.lattice[bx0];
        let j = self.lattice[bx1];
        let b00 = self.lattice[i + by0];
        let b10 = self.lattice[j + by0];
        let b01 = self.lattice[i + by1];
        let b11 = self.lattice[j + by1];
        let sx = s_curve(rx0);
        let sy = s_curve(ry0);
        let g = &self.gradient[ch];
        let dot = |q: [f32; 2], x: f32, y: f32| x * q[0] + y * q[1];
        let lerp = |t: f32, a: f32, b: f32| a + t * (b - a);
        let a = lerp(sx, dot(g[b00], rx0, ry0), dot(g[b10], rx1, ry0));
        let b = lerp(sx, dot(g[b01], rx0, ry1), dot(g[b11], rx1, ry1));
        lerp(sy, a, b)
    }

    #[allow(clippy::too_many_arguments)]
    fn turbulence(&self, ch: usize, x: f32, y: f32, bfx: f32, bfy: f32, octaves: u32, fractal: bool, tile: Option<(f32, f32, f32, f32)>) -> f32 {
        let (mut bfx, mut bfy) = (bfx, bfy);
        let mut stitch = None;
        if let Some((tx, ty, tw, th)) = tile {
            if bfx != 0.0 {
                let lo = (tw * bfx).floor() / tw;
                let hi = (tw * bfx).ceil() / tw;
                bfx = if bfx / lo < hi / bfx { lo } else { hi };
            }
            if bfy != 0.0 {
                let lo = (th * bfy).floor() / th;
                let hi = (th * bfy).ceil() / th;
                bfy = if bfy / lo < hi / bfy { lo } else { hi };
            }
            let w = (tw * bfx + 0.5) as i64;
            let h = (th * bfy + 0.5) as i64;
            stitch = Some((w, h, (tx * bfx) as i64 + 4096 + w, (ty * bfy) as i64 + 4096 + h));
        }
        let mut sum = 0.0;
        let (mut vx, mut vy) = (x * bfx, y * bfy);
        let mut ratio = 1.0;
        for _ in 0..octaves.min(10) {
            let n = self.noise2(ch, vx, vy, stitch);
            sum += if fractal { n / ratio } else { n.abs() / ratio };
            vx *= 2.0;
            vy *= 2.0;
            ratio *= 2.0;
            if let Some((w, h, wx, wy)) = &mut stitch {
                *w *= 2;
                *h *= 2;
                *wx = 2 * *wx - 4096;
                *wy = 2 * *wy - 4096;
            }
        }
        sum
    }
}

fn turbulence(e: &Element, g: &FilterGeom, w: usize, h: usize) -> Buf {
    let bf = e.attr("baseFrequency").map(num_list).unwrap_or_default();
    let (bfx, bfy) = (bf.first().copied().unwrap_or(0.0).max(0.0), bf.get(1).or(bf.first()).copied().unwrap_or(0.0).max(0.0));
    let octaves = attr_num(e, "numOctaves", 1.0).max(0.0) as u32;
    let fractal = e.attr("type") == Some("fractalNoise");
    let stitch = e.attr("stitchTiles") == Some("stitch");
    let t = Turbulence::new(attr_num(e, "seed", 0.0));
    let inv = g.to_px.invert().unwrap_or_default();
    let tile = stitch.then_some((g.region.x0, g.region.y0, g.region.width(), g.region.height()));
    let mut out = Buf::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let (ux, uy) = inv.transform_xy(x as f32 + 0.5, y as f32 + 0.5);
            let mut p = [0f32; 4];
            for (c, v) in p.iter_mut().enumerate() {
                let n = t.turbulence(c, ux, uy, bfx, bfy, octaves, fractal, tile);
                *v = if fractal { (n + 1.0) / 2.0 } else { n }.clamp(0.0, 1.0);
            }
            out.px[y * w + x] = premul(p);
        }
    }
    out
}

/// Surface normal from the alpha channel with the filter spec's Sobel
/// kernels (one-sided at the edges).
fn normal(a: &Buf, x: usize, y: usize, ss: f32) -> (f32, f32) {
    let (w, h) = (a.w as i64, a.h as i64);
    let (x, y) = (x as i64, y as i64);
    let al = |x: i64, y: i64| a.px[(y * w + x) as usize][3];
    let (xl, xr) = (if x > 0 { x - 1 } else { x }, if x + 1 < w { x + 1 } else { x });
    let (yt, yb) = (if y > 0 { y - 1 } else { y }, if y + 1 < h { y + 1 } else { y });
    let rows: Vec<(i64, f32)> = [(y - 1, 1.0), (y, 2.0), (y + 1, 1.0)].into_iter().filter(|&(r, _)| r >= 0 && r < h).collect();
    let cols: Vec<(i64, f32)> = [(x - 1, 1.0), (x, 2.0), (x + 1, 1.0)].into_iter().filter(|&(c, _)| c >= 0 && c < w).collect();
    let nx = if xr > xl {
        let sum: f32 = rows.iter().map(|&(r, wt)| wt * (al(xr, r) - al(xl, r))).sum();
        let ws: f32 = rows.iter().map(|r| r.1).sum();
        -ss * 2.0 / ((xr - xl) as f32 * ws) * sum
    } else {
        0.0
    };
    let ny = if yb > yt {
        let sum: f32 = cols.iter().map(|&(c, wt)| wt * (al(c, yb) - al(c, yt))).sum();
        let ws: f32 = cols.iter().map(|c| c.1).sum();
        -ss * 2.0 / ((yb - yt) as f32 * ws) * sum
    } else {
        0.0
    };
    (nx, ny)
}

/// feDiffuseLighting / feSpecularLighting.
fn lighting(b: &Buf, e: &Element, g: &FilterGeom, linear: bool, specular: bool) -> Buf {
    let ss = attr_num(e, "surfaceScale", 1.0);
    let k = attr_num(e, if specular { "specularConstant" } else { "diffuseConstant" }, 1.0);
    let spec_exp = attr_num(e, "specularExponent", 1.0).clamp(1.0, 128.0);
    let col = prop(e, "lighting-color").and_then(|v| super::svg::parse_color(&v, [255, 255, 255])).unwrap_or([255, 255, 255]);
    let lc = col.map(|c| {
        let v = c as f32 / 255.0;
        if linear {
            to_linear(v)
        } else {
            v
        }
    });
    let Some(light) = e.elements().find(|l| matches!(l.tag(), "feDistantLight" | "fePointLight" | "feSpotLight")) else { return Buf::new(b.w, b.h) };
    // Light positions in buffer pixels; z scaled like x and y.
    let (sx, sy) = g.scale();
    let zs = (sx * sy).sqrt();
    let pos = |px: &str, py: &str, pz: &str| -> [f32; 3] {
        let (mut x, mut y, mut z) = (attr_num(light, px, 0.0), attr_num(light, py, 0.0), attr_num(light, pz, 0.0));
        if g.primitive_bbox_units {
            x = g.bbox.x0 + x * g.bbox.width();
            y = g.bbox.y0 + y * g.bbox.height();
            z *= ((g.bbox.width().powi(2) + g.bbox.height().powi(2)) / 2.0).sqrt();
        }
        let (dx, dy) = g.to_px.transform_xy(x, y);
        [dx, dy, z * zs]
    };
    let norm = |v: [f32; 3]| {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
        [v[0] / l, v[1] / l, v[2] / l]
    };
    let distant = (light.tag() == "feDistantLight").then(|| {
        let (az, el) = (attr_num(light, "azimuth", 0.0).to_radians(), attr_num(light, "elevation", 0.0).to_radians());
        [az.cos() * el.cos(), az.sin() * el.cos(), el.sin()]
    });
    let lpos = pos("x", "y", "z");
    let spot = (light.tag() == "feSpotLight").then(|| {
        let at = pos("pointsAtX", "pointsAtY", "pointsAtZ");
        let s = norm([at[0] - lpos[0], at[1] - lpos[1], at[2] - lpos[2]]);
        let exp = attr_num(light, "specularExponent", 1.0);
        let cone = light.attr("limitingConeAngle").and_then(|v| v.trim().parse::<f32>().ok()).map(|a| a.abs().to_radians().cos());
        (s, exp, cone)
    });
    let mut out = Buf::new(b.w, b.h);
    for y in 0..b.h {
        for x in 0..b.w {
            let (nx, ny) = normal(b, x, y, ss);
            let n = norm([nx, ny, 1.0]);
            let z = ss * b.px[y * b.w + x][3];
            let l = match distant {
                Some(d) => d,
                None => norm([lpos[0] - (x as f32 + 0.5), lpos[1] - (y as f32 + 0.5), lpos[2] - z]),
            };
            let mut c = lc;
            if let Some((s, exp, cone)) = spot {
                let minus_ls = -(l[0] * s[0] + l[1] * s[1] + l[2] * s[2]);
                let f = if minus_ls <= 0.0 || cone.map(|c| minus_ls < c).unwrap_or(false) { 0.0 } else { minus_ls.powf(exp) };
                c = c.map(|v| v * f);
            }
            out.px[y * b.w + x] = if specular {
                let h = norm([l[0], l[1], l[2] + 1.0]);
                let f = k * (n[0] * h[0] + n[1] * h[1] + n[2] * h[2]).max(0.0).powf(spec_exp);
                let r = c.map(|v| (v * f).clamp(0.0, 1.0));
                let a = r[0].max(r[1]).max(r[2]);
                [r[0].min(a), r[1].min(a), r[2].min(a), a]
            } else {
                let f = k * (n[0] * l[0] + n[1] * l[1] + n[2] * l[2]).max(0.0);
                let r = c.map(|v| (v * f).clamp(0.0, 1.0));
                [r[0], r[1], r[2], 1.0]
            };
        }
    }
    out
}

/// Resolves `in`/`in2`: a named result or a standard input.
fn input(name: Option<&str>, results: &[(String, Buf, bool)], source: &(Buf, bool), last: &(Buf, bool), bg: &(Buf, bool)) -> (Buf, bool) {
    match name {
        Some("SourceGraphic") => source.clone(),
        Some("SourceAlpha") => (source.0.map(|p| [0.0, 0.0, 0.0, p[3]]), source.1),
        Some("BackgroundImage") => bg.clone(),
        Some("BackgroundAlpha") => (bg.0.map(|p| [0.0, 0.0, 0.0, p[3]]), bg.1),
        Some("FillPaint") | Some("StrokePaint") => (Buf::new(source.0.w, source.0.h), source.1),
        Some(n) => results.iter().rev().find(|r| r.0 == n).map(|r| (r.1.clone(), r.2)).unwrap_or_else(|| last.clone()),
        None => last.clone(),
    }
}

fn in_space((b, lin): (Buf, bool), linear: bool) -> Buf {
    if lin == linear {
        b
    } else {
        convert(&b, linear)
    }
}

fn flood_color(e: &Element, linear: bool) -> [f32; 4] {
    let c = prop(e, "flood-color").and_then(|v| super::svg::parse_color(&v, [0, 0, 0])).unwrap_or([0, 0, 0]);
    let o = prop(e, "flood-opacity").and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0).clamp(0.0, 1.0);
    let f = |v: u8| {
        let s = v as f32 / 255.0;
        if linear {
            to_linear(s)
        } else {
            s
        }
    };
    [f(c[0]) * o, f(c[1]) * o, f(c[2]) * o, o]
}

/// Clears pixels outside a primitive's subregion.
fn clip_subregion(b: &mut Buf, e: &Element, g: &FilterGeom) {
    let has = ["x", "y", "width", "height"].iter().any(|a| e.attr(a).is_some());
    if !has {
        return;
    }
    let val = |a: &str, d: f32, of: f32, origin: f32| -> f32 {
        match e.attr(a) {
            Some(v) => {
                let v = v.trim();
                if let Some(p) = v.strip_suffix('%') {
                    origin + p.parse::<f32>().unwrap_or(0.0) / 100.0 * of
                } else {
                    let n: f32 = v.parse().unwrap_or(0.0);
                    if g.primitive_bbox_units {
                        origin + n * of
                    } else {
                        n
                    }
                }
            }
            None => d,
        }
    };
    let (bo, bw) = if g.primitive_bbox_units { ((g.bbox.x0, g.bbox.y0), (g.bbox.width(), g.bbox.height())) } else { ((0.0, 0.0), (g.region.width(), g.region.height())) };
    let x = val("x", g.region.x0, bw.0, bo.0);
    let y = val("y", g.region.y0, bw.1, bo.1);
    let w = match e.attr("width") {
        Some(_) => val("width", 0.0, bw.0, 0.0),
        None => g.region.x1 - x,
    };
    let h = match e.attr("height") {
        Some(_) => val("height", 0.0, bw.1, 0.0),
        None => g.region.y1 - y,
    };
    let r = g.to_px.transform_rect(&Rect::new(x, y, x + w, y + h));
    for py in 0..b.h {
        for px in 0..b.w {
            let (cx, cy) = (px as f32 + 0.5, py as f32 + 0.5);
            if cx < r.x0 || cx > r.x1 || cy < r.y0 || cy > r.y1 {
                b.px[py * b.w + px] = [0.0; 4];
            }
        }
    }
}

/// Runs the primitives (children of `prims`) of `filter` on `source` and
/// the optional `background` (both sRGB, premultiplied).
pub fn apply(filter: &Element, prims: &Element, source: Buf, background: Option<Buf>, g: &FilterGeom) -> Buf {
    let default_linear = prop(filter, "color-interpolation-filters").map(|v| v != "sRGB").unwrap_or(true);
    let (w, h) = (source.w, source.h);
    let bg = (background.unwrap_or_else(|| Buf::new(w, h)), false);
    let src = (source, false);
    let mut results: Vec<(String, Buf, bool)> = Vec::new();
    let mut last = src.clone();
    for e in prims.elements() {
        let tag = e.tag();
        if !tag.starts_with("fe") {
            continue;
        }
        let linear = prop(e, "color-interpolation-filters").map(|v| v != "sRGB").unwrap_or(default_linear);
        let in1 = || in_space(input(e.attr("in"), &results, &src, &last, &bg), linear);
        let in2 = || in_space(input(e.attr("in2"), &results, &src, &last, &bg), linear);
        let mut out = match tag {
            "feGaussianBlur" => {
                let sd = e.attr("stdDeviation").map(num_list).unwrap_or_default();
                let (sx, sy) = (sd.first().copied().unwrap_or(0.0), sd.get(1).or(sd.first()).copied().unwrap_or(0.0));
                gaussian(&in1(), g.len(sx, false), g.len(sy, true))
            }
            "feOffset" => offset(&in1(), g.len(attr_num(e, "dx", 0.0), false), g.len(attr_num(e, "dy", 0.0), true)),
            "feFlood" => {
                let c = flood_color(e, linear);
                Buf { w, h, px: vec![c; w * h] }
            }
            "feColorMatrix" => color_matrix(&in1(), e),
            "feComponentTransfer" => component_transfer(&in1(), e),
            "feComposite" => {
                let k = [attr_num(e, "k1", 0.0), attr_num(e, "k2", 0.0), attr_num(e, "k3", 0.0), attr_num(e, "k4", 0.0)];
                composite(&in1(), &in2(), e.attr("operator").unwrap_or("over"), k)
            }
            "feBlend" => blend(&in1(), &in2(), e.attr("mode").unwrap_or("normal")),
            "feMerge" => {
                let mut acc = Buf::new(w, h);
                for n in e.elements().filter(|n| n.tag() == "feMergeNode") {
                    let layer = in_space(input(n.attr("in"), &results, &src, &last, &bg), linear);
                    acc = composite(&layer, &acc, "over", [0.0; 4]);
                }
                acc
            }
            "feDropShadow" => {
                let sd = e.attr("stdDeviation").map(num_list).unwrap_or_else(|| vec![2.0]);
                let (sx, sy) = (sd.first().copied().unwrap_or(2.0), sd.get(1).or(sd.first()).copied().unwrap_or(2.0));
                let base = in1();
                let c = flood_color(e, linear);
                let alpha = base.map(|p| [0.0, 0.0, 0.0, p[3]]);
                let blurred = gaussian(&alpha, g.len(sx, false), g.len(sy, true));
                let moved = offset(&blurred, g.len(attr_num(e, "dx", 2.0), false), g.len(attr_num(e, "dy", 2.0), true));
                let shadow = moved.map(|p| c.map(|v| v * p[3]));
                composite(&base, &shadow, "over", [0.0; 4])
            }
            "feMorphology" => {
                let r = e.attr("radius").map(num_list).unwrap_or_default();
                let (rx, ry) = (r.first().copied().unwrap_or(0.0), r.get(1).or(r.first()).copied().unwrap_or(0.0));
                let (rx, ry) = (g.len(rx, false).round().clamp(0.0, 256.0) as usize, g.len(ry, true).round().clamp(0.0, 256.0) as usize);
                if rx == 0 && ry == 0 {
                    Buf::new(w, h)
                } else {
                    morphology(&in1(), rx, ry, e.attr("operator") == Some("dilate"))
                }
            }
            "feConvolveMatrix" => convolve(&in1(), e),
            "feTile" => {
                // Repeat the input's subregion (its non-transparent bounds).
                let b = in1();
                let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
                for y in 0..h {
                    for x in 0..w {
                        if b.px[y * w + x][3] > 0.0 {
                            x0 = x0.min(x);
                            y0 = y0.min(y);
                            x1 = x1.max(x + 1);
                            y1 = y1.max(y + 1);
                        }
                    }
                }
                if x1 <= x0 || y1 <= y0 {
                    b
                } else {
                    let (tw, th) = (x1 - x0, y1 - y0);
                    let mut o = Buf::new(w, h);
                    for y in 0..h {
                        for x in 0..w {
                            let sx = x0 + (x as i64 - x0 as i64).rem_euclid(tw as i64) as usize;
                            let sy = y0 + (y as i64 - y0 as i64).rem_euclid(th as i64) as usize;
                            o.px[y * w + x] = b.px[sy * w + sx];
                        }
                    }
                    o
                }
            }
            "feImage" => {
                let mut o = Buf::new(w, h);
                let href = e.attr("href").unwrap_or("");
                if let Some(img) = href.strip_prefix("data:").and_then(|d| d.split_once("base64,")).and_then(|(_, b64)| super::image_doc::decode_image_file(&crate::util::base64_decode(b64))) {
                    // Placed in the subregion (default: the filter region), stretched.
                    let r = g.to_px.transform_rect(&g.region);
                    let data = &img.data;
                    let n = img.n as usize;
                    for y in 0..h {
                        for x in 0..w {
                            let (fx, fy) = ((x as f32 + 0.5 - r.x0) / r.width(), (y as f32 + 0.5 - r.y0) / r.height());
                            if !(0.0..1.0).contains(&fx) || !(0.0..1.0).contains(&fy) {
                                continue;
                            }
                            let (ix, iy) = ((fx * img.w as f32) as usize, (fy * img.h as f32) as usize);
                            let i = (iy * img.w as usize + ix) * n;
                            o.px[y * w + x] = match n {
                                4 => [data[i] as f32 / 255.0, data[i + 1] as f32 / 255.0, data[i + 2] as f32 / 255.0, data[i + 3] as f32 / 255.0],
                                3 => [data[i] as f32 / 255.0, data[i + 1] as f32 / 255.0, data[i + 2] as f32 / 255.0, 1.0],
                                _ if img.gray => {
                                    let v = data[i] as f32 / 255.0;
                                    [v, v, v, 1.0]
                                }
                                _ => [data[i] as f32 / 255.0; 4],
                            };
                        }
                    }
                }
                if linear {
                    convert(&o, true)
                } else {
                    o
                }
            }
            "feTurbulence" => turbulence(e, g, w, h),
            "feDiffuseLighting" => lighting(&in1(), e, g, linear, false),
            "feSpecularLighting" => lighting(&in1(), e, g, linear, true),
            // Unknown primitives pass their input through.
            _ => in1(),
        };
        clip_subregion(&mut out, e, g);
        let space = if tag == "feTurbulence" { false } else { linear };
        if let Some(name) = e.attr("result") {
            results.push((name.to_string(), out.clone(), space));
        }
        last = (out, space);
    }
    in_space(last, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_preserves_mass_and_spreads() {
        let mut b = Buf::new(41, 1);
        b.px[20] = [1.0, 0.0, 0.0, 1.0];
        let o = gaussian(&b, 4.0, 0.0);
        let total: f32 = o.px.iter().map(|p| p[3]).sum();
        assert!((total - 1.0).abs() < 1e-3, "{total}");
        assert!(o.px[20][3] < 0.2 && o.px[24][3] > 0.02);
        // Symmetric around the source pixel.
        assert!((o.px[15][3] - o.px[25][3]).abs() < 0.02);
    }

    #[test]
    fn compositing_and_colour() {
        let a = Buf { w: 1, h: 1, px: vec![[0.5, 0.0, 0.0, 0.5]] };
        let b = Buf { w: 1, h: 1, px: vec![[0.0, 1.0, 0.0, 1.0]] };
        assert_eq!(composite(&a, &b, "over", [0.0; 4]).px[0], [0.5, 0.5, 0.0, 1.0]);
        assert_eq!(composite(&a, &b, "in", [0.0; 4]).px[0], [0.5, 0.0, 0.0, 0.5]);
        assert_eq!(composite(&a, &b, "out", [0.0; 4]).px[0], [0.0, 0.0, 0.0, 0.0]);
        assert!((to_srgb(to_linear(0.3)) - 0.3).abs() < 1e-5);
        let shifted = offset(&Buf { w: 3, h: 1, px: vec![[1.0; 4], [0.0; 4], [0.0; 4]] }, 2.0, 0.0);
        assert_eq!(shifted.px[2], [1.0; 4]);
    }

    #[test]
    fn morphology_matches_brute_force() {
        let mut b = Buf::new(9, 1);
        b.px[4] = [1.0; 4];
        b.px[0] = [0.5; 4];
        let d = morphology(&b, 2, 0, true);
        let alpha: Vec<f32> = d.px.iter().map(|p| p[3]).collect();
        assert_eq!(alpha, vec![0.5, 0.5, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0]);
        let e = morphology(&Buf { w: 5, h: 1, px: vec![[1.0; 4]; 5] }, 1, 0, false);
        let alpha: Vec<f32> = e.px.iter().map(|p| p[3]).collect();
        assert_eq!(alpha, vec![0.0, 1.0, 1.0, 1.0, 0.0]);
    }
}
