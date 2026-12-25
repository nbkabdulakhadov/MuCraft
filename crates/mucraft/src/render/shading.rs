//! Shadings (ISO 32000-1 §8.7.4.5): function-based, axial, radial and the
//! mesh types 4–7 (meshes are decoded into Gouraud triangles).

use super::colorspace::ColorSpace;
use super::function::Function;
use crate::geom::{Matrix, Rect};
use crate::pdf::document::Document;
use crate::pdf::object::{Dict, Object};
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
pub struct Vertex {
    pub x: f32,
    pub y: f32,
    /// Either [t] (with function) or colour components.
    pub c: [f32; 4],
}

#[derive(Debug, Clone)]
pub enum ShadeKind {
    Function { domain: [f32; 4], matrix: Matrix },
    Axial { coords: [f32; 4], extend: (bool, bool) },
    Radial { coords: [f32; 6], extend: (bool, bool) },
    Mesh { tris: Vec<[Vertex; 3]> },
}

#[derive(Debug, Clone)]
pub struct Shading {
    pub kind: ShadeKind,
    pub cs: Arc<ColorSpace>,
    pub func: Option<Arc<Function>>,
    pub domain: (f32, f32),
    pub bbox: Option<Rect>,
    /// Fills the area around the shading when it is a pattern; `sh` has none.
    pub background: Option<[u8; 3]>,
    /// 256-entry colour table over the parametric domain (axial/radial/mesh+function).
    pub lut: Vec<[u8; 3]>,
    ncomp: usize,
}

impl Shading {
    /// A gradient shading defined directly by a colour table (used by SVG/XPS).
    pub fn from_lut(kind: ShadeKind, lut: Vec<[u8; 3]>) -> Shading {
        Shading { kind, cs: Arc::new(ColorSpace::Rgb), func: None, domain: (0.0, 1.0), bbox: None, background: None, lut, ncomp: 3 }
    }

    pub fn load(doc: &Document, o: &Object, res: Option<&Dict>) -> Option<Arc<Shading>> {
        let obj = doc.resolve(o);
        let d = obj.as_dict()?;
        let st = doc.dict_get_int(d, b"ShadingType")?;
        let cs = ColorSpace::load(doc, &doc.dict_get(d, b"ColorSpace"), res).unwrap_or(Arc::new(ColorSpace::Gray));
        if cs.is_pattern() {
            return None;
        }
        let func = d.get(b"Function").and_then(|f| Function::load(doc, f));
        let bbox = d.get(b"BBox").and_then(|b| doc.rect(b));
        let background = doc.dict_get(d, b"Background").as_array().map(|a| {
            let v: Vec<f32> = a.iter().map(|x| doc.resolve(x).as_f32().unwrap_or(0.0)).collect();
            cs.to_rgb8(&v)
        });
        let farr = |k: &[u8]| -> Vec<f32> {
            doc.dict_get(d, k).as_array().map(|a| a.iter().map(|x| doc.resolve(x).as_f32().unwrap_or(0.0)).collect()).unwrap_or_default()
        };
        let ext = farr(b"Extend");
        let extend = (
            doc.dict_get(d, b"Extend").as_array().and_then(|a| a.first().and_then(|x| doc.resolve(x).as_bool())).unwrap_or(false),
            doc.dict_get(d, b"Extend").as_array().and_then(|a| a.get(1).and_then(|x| doc.resolve(x).as_bool())).unwrap_or(false),
        );
        let _ = ext;
        let dom = farr(b"Domain");
        let domain = if dom.len() >= 2 { (dom[0], dom[1]) } else { (0.0, 1.0) };
        let ncomp = cs.n();
        let kind = match st {
            1 => {
                let dm = if dom.len() >= 4 { [dom[0], dom[1], dom[2], dom[3]] } else { [0.0, 1.0, 0.0, 1.0] };
                let m = doc.dict_get(d, b"Matrix").to_f32_array::<6>().map(Matrix::from_array).unwrap_or_default();
                func.as_ref()?;
                ShadeKind::Function { domain: dm, matrix: m }
            }
            2 => {
                let c = farr(b"Coords");
                if c.len() < 4 {
                    return None;
                }
                ShadeKind::Axial { coords: [c[0], c[1], c[2], c[3]], extend }
            }
            3 => {
                let c = farr(b"Coords");
                // A circle of negative radius is an error: nothing is painted.
                if c.len() < 6 || c[2] < 0.0 || c[5] < 0.0 {
                    return None;
                }
                ShadeKind::Radial { coords: [c[0], c[1], c[2], c[3], c[4], c[5]], extend }
            }
            4..=7 => {
                let s = obj.as_stream()?;
                let data = doc.decode_stream(s).ok()?;
                let ncols = if func.is_some() { 1 } else { ncomp.min(4) };
                let tris = decode_mesh(doc, d, &data, st, ncols)?;
                ShadeKind::Mesh { tris }
            }
            _ => return None,
        };
        let mut sh = Shading { kind, cs, func, domain, bbox, background, lut: Vec::new(), ncomp };
        if sh.func.is_some() && !matches!(sh.kind, ShadeKind::Function { .. }) {
            let (t0, t1) = if matches!(sh.kind, ShadeKind::Mesh { .. }) { (0.0, 1.0) } else { domain };
            let _ = (t0, t1);
            sh.lut = (0..256)
                .map(|i| {
                    let t = domain.0 + (domain.1 - domain.0) * i as f32 / 255.0;
                    sh.eval_t(t)
                })
                .collect();
        }
        Some(Arc::new(sh))
    }

    /// Colour for parametric value `t` (function shadings with 1 input).
    pub fn eval_t(&self, t: f32) -> [u8; 3] {
        let mut out = [0f32; 32];
        if let Some(f) = &self.func {
            let n = f.outputs().clamp(1, 32);
            f.eval(&[t], &mut out[..n]);
        }
        self.cs.to_rgb8(&out[..self.ncomp.min(32)])
    }

    /// Colour for 2-D function shading input.
    pub fn eval_xy(&self, x: f32, y: f32) -> [f32; 3] {
        let mut out = [0f32; 32];
        if let Some(f) = &self.func {
            let n = f.outputs().clamp(1, 32);
            f.eval(&[x, y], &mut out[..n]);
        }
        self.cs.to_rgb(&out[..self.ncomp.min(32)]).map(|v| v.clamp(0.0, 1.0))
    }

    /// Colour of a mesh vertex value.
    pub fn eval_vertex(&self, c: &[f32; 4]) -> [u8; 3] {
        if self.func.is_some() {
            let (d0, d1) = self.domain;
            let s = if d1 != d0 { (c[0] - d0) / (d1 - d0) } else { 0.0 };
            let i = (s.clamp(0.0, 1.0) * 255.0 + 0.5) as usize;
            return self.lut[i.min(255)];
        }
        self.cs.to_rgb8(&c[..self.ncomp.min(4)])
    }

    pub fn uses_function_lut(&self) -> bool {
        !self.lut.is_empty()
    }

    /// Bounds in shading space (None = infinite).
    pub fn bounds(&self) -> Option<Rect> {
        let r = match &self.kind {
            _ if self.background.is_some() => None,
            ShadeKind::Mesh { tris } => {
                let mut r = Rect::new(f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                for t in tris {
                    for v in t {
                        r.include_point(v.x, v.y);
                    }
                }
                Some(r)
            }
            ShadeKind::Function { domain, matrix } => Some(matrix.transform_rect(&Rect::new(domain[0], domain[2], domain[1], domain[3]))),
            _ => None,
        };
        match (r, self.bbox) {
            (Some(a), Some(b)) => Some(a.intersect(&b)),
            (Some(a), None) => Some(a),
            (None, b) => b,
        }
    }
}

struct BitReader<'a> {
    d: &'a [u8],
    pos: usize,
}

impl BitReader<'_> {
    fn read(&mut self, n: u32) -> Option<u64> {
        if n == 0 {
            return Some(0);
        }
        if self.pos + n as usize > self.d.len() * 8 {
            return None;
        }
        let mut v = 0u64;
        for _ in 0..n {
            let b = (self.d[self.pos >> 3] >> (7 - (self.pos & 7))) & 1;
            v = (v << 1) | b as u64;
            self.pos += 1;
        }
        Some(v)
    }
    fn align(&mut self) {
        self.pos = self.pos.div_ceil(8) * 8;
    }
}

fn decode_mesh(doc: &Document, d: &Dict, data: &[u8], st: i64, ncols: usize) -> Option<Vec<[Vertex; 3]>> {
    let bpcoord = doc.dict_get_int(d, b"BitsPerCoordinate").unwrap_or(16).clamp(1, 32) as u32;
    let bpcomp = doc.dict_get_int(d, b"BitsPerComponent").unwrap_or(8).clamp(1, 16) as u32;
    let bpflag = doc.dict_get_int(d, b"BitsPerFlag").unwrap_or(8).clamp(0, 8) as u32;
    let dec: Vec<f32> = doc.dict_get(d, b"Decode").as_array()?.iter().map(|x| doc.resolve(x).as_f32().unwrap_or(0.0)).collect();
    if dec.len() < 4 + 2 * ncols {
        return None;
    }
    let maxc = ((1u64 << bpcoord) - 1) as f32;
    let maxk = ((1u64 << bpcomp) - 1) as f32;
    let mut br = BitReader { d: data, pos: 0 };
    let read_xy = |br: &mut BitReader| -> Option<(f32, f32)> {
        let x = br.read(bpcoord)? as f32;
        let y = br.read(bpcoord)? as f32;
        Some((dec[0] + x * (dec[1] - dec[0]) / maxc, dec[2] + y * (dec[3] - dec[2]) / maxc))
    };
    let read_c = |br: &mut BitReader| -> Option<[f32; 4]> {
        let mut c = [0f32; 4];
        for k in 0..ncols {
            let v = br.read(bpcomp)? as f32;
            c[k] = dec[4 + 2 * k] + v * (dec[5 + 2 * k] - dec[4 + 2 * k]) / maxk;
        }
        Some(c)
    };
    let mut tris = Vec::new();
    const MAX_TRIS: usize = 2_000_000;
    match st {
        4 => {
            let mut va: Option<Vertex> = None;
            let mut vb: Option<Vertex> = None;
            let mut vc: Option<Vertex> = None;
            while tris.len() < MAX_TRIS {
                let Some(flag) = br.read(bpflag) else { break };
                let Some((x, y)) = read_xy(&mut br) else { break };
                let Some(c) = read_c(&mut br) else { break };
                br.align();
                let v = Vertex { x, y, c };
                match flag {
                    0 => {
                        // Need two more vertices.
                        let mut vs = vec![v];
                        for _ in 0..2 {
                            let _ = br.read(bpflag);
                            let (Some((x, y)), Some(c)) = (read_xy(&mut br), read_c(&mut br)) else { break };
                            br.align();
                            vs.push(Vertex { x, y, c });
                        }
                        if vs.len() < 3 {
                            break;
                        }
                        va = Some(vs[0]);
                        vb = Some(vs[1]);
                        vc = Some(vs[2]);
                        tris.push([vs[0], vs[1], vs[2]]);
                    }
                    1 => {
                        if let (Some(b), Some(cc)) = (vb, vc) {
                            tris.push([b, cc, v]);
                            va = Some(b);
                            vb = Some(cc);
                            vc = Some(v);
                        }
                    }
                    _ => {
                        if let (Some(a), Some(cc)) = (va, vc) {
                            tris.push([a, cc, v]);
                            vb = Some(cc);
                            vc = Some(v);
                        }
                    }
                }
            }
        }
        5 => {
            let per_row = doc.dict_get_int(d, b"VerticesPerRow").unwrap_or(2).clamp(2, 1 << 16) as usize;
            let mut prev: Vec<Vertex> = Vec::new();
            loop {
                let mut row = Vec::with_capacity(per_row);
                for _ in 0..per_row {
                    let (Some((x, y)), Some(c)) = (read_xy(&mut br), read_c(&mut br)) else { break };
                    br.align();
                    row.push(Vertex { x, y, c });
                }
                if row.len() < per_row {
                    break;
                }
                if !prev.is_empty() {
                    for i in 0..per_row - 1 {
                        tris.push([prev[i], prev[i + 1], row[i]]);
                        tris.push([prev[i + 1], row[i + 1], row[i]]);
                    }
                }
                prev = row;
                if tris.len() > MAX_TRIS {
                    break;
                }
            }
        }
        6 | 7 => {
            // Control points p[i][j] stored at (i*4 + j), i,j in 0..4.
            let order12: [usize; 12] = [0, 1, 2, 3, 7, 11, 15, 14, 13, 12, 8, 4];
            let inner: [usize; 4] = [5, 6, 10, 9];
            let mut prev: Option<([(f32, f32); 16], [[f32; 4]; 4])> = None;
            while tris.len() < MAX_TRIS {
                let Some(flag) = br.read(bpflag) else { break };
                let mut p = [(0f32, 0f32); 16];
                let mut c = [[0f32; 4]; 4];
                let (start_pt, start_c) = if flag == 0 {
                    (0, 0)
                } else {
                    let Some((pp, pc)) = prev else { break };
                    let (edge, cols): ([usize; 4], [usize; 2]) = match flag {
                        1 => ([3, 7, 11, 15], [1, 2]),
                        2 => ([15, 14, 13, 12], [2, 3]),
                        _ => ([12, 8, 4, 0], [3, 0]),
                    };
                    for k in 0..4 {
                        p[order12[k]] = pp[edge[k]];
                    }
                    c[0] = pc[cols[0]];
                    c[1] = pc[cols[1]];
                    (4, 2)
                };
                let mut ok = true;
                for &idx in &order12[start_pt..] {
                    match read_xy(&mut br) {
                        Some(v) => p[idx] = v,
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok && st == 7 {
                    for &idx in &inner {
                        match read_xy(&mut br) {
                            Some(v) => p[idx] = v,
                            None => {
                                ok = false;
                                break;
                            }
                        }
                    }
                }
                if ok {
                    for k in start_c..4 {
                        match read_c(&mut br) {
                            Some(v) => c[k] = v,
                            None => {
                                ok = false;
                                break;
                            }
                        }
                    }
                }
                br.align();
                if !ok {
                    break;
                }
                if st == 6 {
                    coons_inner(&mut p);
                }
                // c[0]@p00, c[1]@p03, c[2]@p33, c[3]@p30
                tessellate_patch(&p, &c, &mut tris);
                prev = Some((p, c));
            }
        }
        _ => {}
    }
    Some(tris)
}

fn coons_inner(p: &mut [(f32, f32); 16]) {
    let g = |i: usize, j: usize, p: &[(f32, f32); 16]| p[i * 4 + j];
    let comb = |terms: &[(f32, (f32, f32))]| -> (f32, f32) {
        let mut x = 0.0;
        let mut y = 0.0;
        for (k, v) in terms {
            x += k * v.0;
            y += k * v.1;
        }
        (x / 9.0, y / 9.0)
    };
    let pp = *p;
    // Using 1-based spec names: p11=g(0,0) ... p44=g(3,3)
    let p11 = g(0, 0, &pp);
    let p12 = g(0, 1, &pp);
    let p13 = g(0, 2, &pp);
    let p14 = g(0, 3, &pp);
    let p21 = g(1, 0, &pp);
    let p24 = g(1, 3, &pp);
    let p31 = g(2, 0, &pp);
    let p34 = g(2, 3, &pp);
    let p41 = g(3, 0, &pp);
    let p42 = g(3, 1, &pp);
    let p43 = g(3, 2, &pp);
    let p44 = g(3, 3, &pp);
    p[5] = comb(&[(-4.0, p11), (6.0, p12), (6.0, p21), (-2.0, p14), (-2.0, p41), (3.0, p24), (3.0, p42), (-1.0, p44)]);
    p[6] = comb(&[(-4.0, p14), (6.0, p13), (6.0, p24), (-2.0, p11), (-2.0, p44), (3.0, p21), (3.0, p43), (-1.0, p41)]);
    p[9] = comb(&[(-4.0, p41), (6.0, p42), (6.0, p31), (-2.0, p44), (-2.0, p11), (3.0, p12), (3.0, p34), (-1.0, p14)]);
    p[10] = comb(&[(-4.0, p44), (6.0, p43), (6.0, p34), (-2.0, p41), (-2.0, p14), (3.0, p31), (3.0, p13), (-1.0, p11)]);
}

fn bern(t: f32) -> [f32; 4] {
    let m = 1.0 - t;
    [m * m * m, 3.0 * t * m * m, 3.0 * t * t * m, t * t * t]
}

fn tessellate_patch(p: &[(f32, f32); 16], c: &[[f32; 4]; 4], out: &mut Vec<[Vertex; 3]>) {
    const N: usize = 12;
    let mut grid = [[Vertex { x: 0.0, y: 0.0, c: [0.0; 4] }; N + 1]; N + 1];
    for (vi, row) in grid.iter_mut().enumerate() {
        let v = vi as f32 / N as f32;
        let bv = bern(v);
        for (ui, cell) in row.iter_mut().enumerate() {
            let u = ui as f32 / N as f32;
            let bu = bern(u);
            let mut x = 0.0;
            let mut y = 0.0;
            for i in 0..4 {
                for j in 0..4 {
                    let w = bv[i] * bu[j];
                    x += w * p[i * 4 + j].0;
                    y += w * p[i * 4 + j].1;
                }
            }
            let mut col = [0f32; 4];
            for k in 0..4 {
                col[k] = (1.0 - u) * (1.0 - v) * c[0][k] + u * (1.0 - v) * c[1][k] + u * v * c[2][k] + (1.0 - u) * v * c[3][k];
            }
            *cell = Vertex { x, y, c: col };
        }
    }
    for i in 0..N {
        for j in 0..N {
            out.push([grid[i][j], grid[i][j + 1], grid[i + 1][j]]);
            out.push([grid[i][j + 1], grid[i + 1][j + 1], grid[i + 1][j]]);
        }
    }
}
