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
    for i in 0..len {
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
}
