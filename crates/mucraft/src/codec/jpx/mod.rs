//! JPEG 2000 decoder (ITU-T T.800 / ISO/IEC 15444-1): JP2 container and raw
//! codestreams, all progression orders, precincts, multiple tiles/layers,
//! EBCOT tier-1 with all code-block styles, 5/3 and 9/7 inverse DWT,
//! RCT/ICT, palettes and reduced-resolution decoding.

pub mod mq;
mod t1;

use std::fmt;

#[derive(Debug, Clone)]
pub struct JpxError(pub String);

impl fmt::Display for JpxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for JpxError {}

fn err<T>(m: &str) -> Result<T, JpxError> {
    Err(JpxError(m.to_string()))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum JpxColorSpace {
    Gray,
    Rgb,
    Ycc,
    Cmyk,
    Unknown(u32),
}

#[derive(Debug, Clone)]
pub struct JpxInfo {
    pub width: u32,
    pub height: u32,
    pub num_components: u16,
    pub bits: u8,
    pub colorspace: Option<JpxColorSpace>,
    pub has_palette: bool,
    pub has_alpha: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct JpxOptions {
    /// Discard this many highest resolution levels.
    pub reduce: u8,
}

#[derive(Debug, Clone)]
pub struct JpxImage {
    pub width: u32,
    pub height: u32,
    pub components: u16,
    pub colorspace: JpxColorSpace,
    pub data: Vec<u8>,
    pub alpha: Option<Vec<u8>>,
}

const MAX_SAMPLES: u64 = 1 << 28;

// ---------------------------------------------------------------------------
// JP2 boxes

#[derive(Default)]
struct Jp2Info {
    colorspace: Option<JpxColorSpace>,
    palette: Option<(Vec<u8>, Vec<Vec<i32>>)>, // (bit depths per column, entries[column][index])
    cmap: Vec<(u16, u8, u8)>,                  // (component, mtyp, pcol)
    alpha_channel: Option<u16>,
}

fn rd16(d: &[u8], p: usize) -> u32 {
    ((*d.get(p).unwrap_or(&0) as u32) << 8) | *d.get(p + 1).unwrap_or(&0) as u32
}

fn rd32(d: &[u8], p: usize) -> u32 {
    (rd16(d, p) << 16) | rd16(d, p + 2)
}

/// Returns the codestream slice and JP2 metadata.
fn parse_container(data: &[u8]) -> Result<(&[u8], Jp2Info), JpxError> {
    if data.len() >= 2 && data[0] == 0xFF && data[1] == 0x4F {
        return Ok((data, Jp2Info::default()));
    }
    let mut info = Jp2Info::default();
    let mut codestream = None;
    walk_boxes(data, &mut info, &mut codestream, 0);
    match codestream {
        Some(cs) => Ok((cs, info)),
        None => {
            // Last resort: find an SOC+SIZ marker pair.
            let pos = data.windows(4).position(|w| w == [0xFF, 0x4F, 0xFF, 0x51]);
            match pos {
                Some(p) => Ok((&data[p..], info)),
                None => err("no JPEG 2000 codestream"),
            }
        }
    }
}

fn walk_boxes<'a>(d: &'a [u8], info: &mut Jp2Info, cs: &mut Option<&'a [u8]>, depth: u32) {
    if depth > 8 {
        return;
    }
    let mut p = 0usize;
    while p + 8 <= d.len() {
        let mut len = rd32(d, p) as u64;
        let ty = &d[p + 4..p + 8];
        let mut hdr = 8usize;
        if len == 1 {
            if p + 16 > d.len() {
                break;
            }
            len = ((rd32(d, p + 8) as u64) << 32) | rd32(d, p + 12) as u64;
            hdr = 16;
        } else if len == 0 {
            len = (d.len() - p) as u64;
        }
        let end = (p as u64 + len).min(d.len() as u64) as usize;
        if end < p + hdr {
            break;
        }
        let body = &d[p + hdr..end];
        match ty {
            b"jp2h" | b"res " => walk_boxes(body, info, cs, depth + 1),
            b"jp2c" => {
                if cs.is_none() {
                    *cs = Some(body);
                }
            }
            b"colr" => {
                if body.len() >= 7 && body[0] == 1 && info.colorspace.is_none() {
                    let e = rd32(body, 3);
                    info.colorspace = Some(match e {
                        16 => JpxColorSpace::Rgb,
                        17 => JpxColorSpace::Gray,
                        18 => JpxColorSpace::Ycc,
                        12 => JpxColorSpace::Cmyk,
                        v => JpxColorSpace::Unknown(v),
                    });
                }
            }
            b"pclr" => {
                if body.len() >= 3 {
                    let ne = rd16(body, 0) as usize;
                    let npc = body[2] as usize;
                    let depths: Vec<u8> = body.get(3..3 + npc).map(|s| s.to_vec()).unwrap_or_default();
                    let mut entries = vec![Vec::with_capacity(ne); npc];
                    let mut q = 3 + npc;
                    'outer: for _ in 0..ne {
                        for (c, &bd) in depths.iter().enumerate() {
                            let bits = (bd & 0x7F) as usize + 1;
                            let nb = bits.div_ceil(8);
                            if q + nb > body.len() {
                                break 'outer;
                            }
                            let mut v = 0i32;
                            for k in 0..nb {
                                v = (v << 8) | body[q + k] as i32;
                            }
                            q += nb;
                            entries[c].push(v);
                        }
                    }
                    info.palette = Some((depths, entries));
                }
            }
            b"cmap" => {
                for ch in body.chunks_exact(4) {
                    info.cmap.push((rd16(ch, 0) as u16, ch[2], ch[3]));
                }
            }
            b"cdef" => {
                let n = rd16(body, 0) as usize;
                for i in 0..n {
                    let o = 2 + i * 6;
                    if o + 6 > body.len() {
                        break;
                    }
                    let cn = rd16(body, o) as u16;
                    let typ = rd16(body, o + 2);
                    if typ == 1 || typ == 2 {
                        info.alpha_channel = Some(cn);
                    }
                }
            }
            _ => {}
        }
        p = end;
    }
}

// ---------------------------------------------------------------------------
// Codestream structures

#[derive(Clone, Debug)]
struct CompInfo {
    prec: u32,
    signed: bool,
    dx: u32,
    dy: u32,
}

#[derive(Clone, Debug)]
struct Cod {
    levels: u32,
    xcb: u32,
    ycb: u32,
    cbstyle: u8,
    reversible: bool,
    precincts: Vec<(u32, u32)>, // per resolution (PPx, PPy)
}

#[derive(Clone, Debug)]
struct Qcd {
    style: u8,
    guard: u32,
    /// (exponent, mantissa) per subband (or one for derived).
    steps: Vec<(u32, u32)>,
}

#[derive(Clone, Debug)]
struct TileParams {
    sop: bool,
    eph: bool,
    order: u8,
    layers: u32,
    mct: bool,
    cod: Vec<Cod>,
    qcd: Vec<Qcd>,
    roi: Vec<u32>,
}

struct Header {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    tw: u32,
    th: u32,
    tx0: u32,
    ty0: u32,
    comps: Vec<CompInfo>,
    params: TileParams,
    ppm: Vec<u8>,
}

fn parse_cod_body(b: &[u8], cod: &mut Cod, with_scod: bool) {
    // b starts at SPcod (decomposition levels)
    let _ = with_scod;
    if b.len() < 5 {
        return;
    }
    cod.levels = (b[0] as u32).min(32);
    cod.xcb = ((b[1] & 0xF) as u32 + 2).min(10);
    cod.ycb = ((b[2] & 0xF) as u32 + 2).min(10);
    cod.cbstyle = b[3];
    cod.reversible = b[4] == 1;
    cod.precincts.clear();
    for r in 0..=cod.levels as usize {
        cod.precincts.push(match b.get(5 + r) {
            Some(&v) if b.len() > 5 => ((v & 0xF) as u32, (v >> 4) as u32),
            _ => (15, 15),
        });
    }
}

fn parse_qcd_body(b: &[u8]) -> Qcd {
    let sq = *b.first().unwrap_or(&0);
    let style = sq & 0x1F;
    let guard = (sq >> 5) as u32;
    let mut steps = Vec::new();
    if style == 0 {
        for &v in &b[1.min(b.len())..] {
            steps.push(((v >> 3) as u32, 0));
        }
    } else {
        let mut p = 1;
        while p + 1 < b.len() + 0 && p + 2 <= b.len() {
            let v = rd16(b, p);
            steps.push((v >> 11, v & 0x7FF));
            p += 2;
            if style == 1 {
                break;
            }
        }
    }
    Qcd { style, guard, steps }
}

fn parse_main_header(cs: &[u8]) -> Result<(Header, usize), JpxError> {
    if cs.len() < 4 || cs[0] != 0xFF || cs[1] != 0x4F {
        return err("missing SOC");
    }
    let mut p = 2usize;
    let mut h: Option<Header> = None;
    let mut cod_default: Option<Cod> = None;
    let mut coc: Vec<(usize, Cod)> = Vec::new();
    let mut qcd_default: Option<Qcd> = None;
    let mut qcc: Vec<(usize, Qcd)> = Vec::new();
    let mut rgn: Vec<(usize, u32)> = Vec::new();
    let mut sop = false;
    let mut eph = false;
    let mut order = 0;
    let mut layers = 1;
    let mut mct = false;
    let mut ppm = Vec::new();
    loop {
        if p + 4 > cs.len() {
            return err("truncated main header");
        }
        if cs[p] != 0xFF {
            return err("bad marker in main header");
        }
        let m = cs[p + 1];
        if m == 0x90 {
            break; // SOT
        }
        let len = rd16(cs, p + 2) as usize;
        if len < 2 {
            return err("bad marker segment length");
        }
        let seg = &cs[(p + 4).min(cs.len())..(p + 2 + len).min(cs.len()).max((p + 4).min(cs.len()))];
        match m {
            0x51 => {
                if seg.len() < 36 {
                    return err("short SIZ");
                }
                let nc = rd16(seg, 34) as usize;
                let mut comps = Vec::new();
                for i in 0..nc {
                    let o = 36 + i * 3;
                    if o + 3 > seg.len() {
                        return err("short SIZ components");
                    }
                    comps.push(CompInfo {
                        prec: ((seg[o] & 0x7F) as u32 + 1).min(31),
                        signed: seg[o] & 0x80 != 0,
                        dx: (seg[o + 1] as u32).max(1),
                        dy: (seg[o + 2] as u32).max(1),
                    });
                }
                h = Some(Header {
                    x1: rd32(seg, 2),
                    y1: rd32(seg, 6),
                    x0: rd32(seg, 10),
                    y0: rd32(seg, 14),
                    tw: rd32(seg, 18).max(1),
                    th: rd32(seg, 22).max(1),
                    tx0: rd32(seg, 26),
                    ty0: rd32(seg, 30),
                    comps,
                    params: TileParams { sop: false, eph: false, order: 0, layers: 1, mct: false, cod: vec![], qcd: vec![], roi: vec![] },
                    ppm: Vec::new(),
                });
            }
            0x52 => {
                if seg.len() >= 5 {
                    let scod = seg[0];
                    sop = scod & 2 != 0;
                    eph = scod & 4 != 0;
                    order = seg[1];
                    layers = rd16(seg, 2).max(1);
                    mct = seg[4] != 0;
                    let mut c = Cod { levels: 5, xcb: 6, ycb: 6, cbstyle: 0, reversible: true, precincts: vec![] };
                    let mut body = seg[5..].to_vec();
                    if scod & 1 == 0 {
                        body.truncate(5);
                    }
                    parse_cod_body(&body, &mut c, true);
                    cod_default = Some(c);
                }
            }
            0x53 => {
                let nc = h.as_ref().map(|h| h.comps.len()).unwrap_or(0);
                let (ci, o) = if nc < 257 { (seg.first().copied().unwrap_or(0) as usize, 1) } else { (rd16(seg, 0) as usize, 2) };
                if seg.len() > o {
                    let scoc = seg[o];
                    let mut c = cod_default.clone().unwrap_or(Cod { levels: 5, xcb: 6, ycb: 6, cbstyle: 0, reversible: true, precincts: vec![] });
                    let mut body = seg[o + 1..].to_vec();
                    if scoc & 1 == 0 {
                        body.truncate(5);
                    }
                    parse_cod_body(&body, &mut c, false);
                    coc.push((ci, c));
                }
            }
            0x5C => qcd_default = Some(parse_qcd_body(seg)),
            0x5D => {
                let nc = h.as_ref().map(|h| h.comps.len()).unwrap_or(0);
                let (ci, o) = if nc < 257 { (seg.first().copied().unwrap_or(0) as usize, 1) } else { (rd16(seg, 0) as usize, 2) };
                qcc.push((ci, parse_qcd_body(&seg[o.min(seg.len())..])));
            }
            0x5E => {
                let nc = h.as_ref().map(|h| h.comps.len()).unwrap_or(0);
                let (ci, o) = if nc < 257 { (seg.first().copied().unwrap_or(0) as usize, 1) } else { (rd16(seg, 0) as usize, 2) };
                if seg.len() >= o + 2 {
                    rgn.push((ci, seg[o + 1] as u32));
                }
            }
            0x60 => {
                // PPM: Zppm then Nppm(4) + data repeated
                let mut q = 1;
                while q + 4 <= seg.len() {
                    let n = rd32(seg, q) as usize;
                    q += 4;
                    let e = (q + n).min(seg.len());
                    ppm.extend_from_slice(&seg[q..e]);
                    q = e;
                }
            }
            _ => {}
        }
        p += 2 + len;
    }
    let Some(mut h) = h else { return err("missing SIZ") };
    let nc = h.comps.len();
    let cod = cod_default.ok_or_else(|| JpxError("missing COD".into()))?;
    let qcd = qcd_default.ok_or_else(|| JpxError("missing QCD".into()))?;
    let mut cods = vec![cod; nc];
    for (ci, c) in coc {
        if ci < nc {
            cods[ci] = c;
        }
    }
    let mut qcds = vec![qcd; nc];
    for (ci, q) in qcc {
        if ci < nc {
            qcds[ci] = q;
        }
    }
    let mut roi = vec![0; nc];
    for (ci, s) in rgn {
        if ci < nc {
            roi[ci] = s;
        }
    }
    h.params = TileParams { sop, eph, order, layers, mct, cod: cods, qcd: qcds, roi };
    h.ppm = ppm;
    Ok((h, p))
}

// ---------------------------------------------------------------------------
// Tag trees

struct TagTree {
    w: usize,
    h: usize,
    /// Level offsets into nodes; level 0 = leaves.
    levels: Vec<(usize, usize, usize)>, // (offset, w, h)
    value: Vec<i32>,
    low: Vec<i32>,
}

impl TagTree {
    fn new(w: usize, h: usize) -> TagTree {
        let mut levels = Vec::new();
        let (mut lw, mut lh) = (w.max(1), h.max(1));
        let mut off = 0;
        loop {
            levels.push((off, lw, lh));
            off += lw * lh;
            if lw == 1 && lh == 1 {
                break;
            }
            lw = lw.div_ceil(2);
            lh = lh.div_ceil(2);
        }
        TagTree { w, h, levels, value: vec![i32::MAX; off], low: vec![0; off] }
    }

    /// Decodes until the leaf's value is known to be < threshold or >= threshold.
    fn decode(&mut self, x: usize, y: usize, threshold: i32, bits: &mut HeaderBits<'_>) -> Option<bool> {
        let mut path = [0usize; 32];
        let n = self.levels.len().min(32);
        for (i, &(off, lw, _)) in self.levels.iter().enumerate().take(n) {
            path[i] = off + (y >> i) * lw + (x >> i);
        }
        let mut low = 0i32;
        for i in (0..n).rev() {
            let node = path[i];
            if low > self.low[node] {
                self.low[node] = low;
            } else {
                low = self.low[node];
            }
            while low < threshold {
                if low >= self.value[node] {
                    break;
                }
                if bits.bit()? {
                    self.value[node] = low;
                    break;
                }
                low += 1;
            }
            self.low[node] = low;
        }
        let _ = (self.w, self.h);
        Some(self.value[path[0]] < threshold)
    }

    fn value(&self, x: usize, y: usize) -> i32 {
        let (off, lw, _) = self.levels[0];
        self.value[off + y * lw + x]
    }
}

struct HeaderBits<'a> {
    d: &'a [u8],
    p: usize,
    buf: u32,
    ct: u32,
}

impl<'a> HeaderBits<'a> {
    fn new(d: &'a [u8], p: usize) -> Self {
        HeaderBits { d, p, buf: 0, ct: 0 }
    }

    fn bit(&mut self) -> Option<bool> {
        if self.ct == 0 {
            if self.p >= self.d.len() {
                return None;
            }
            let was_ff = self.buf == 0xFF;
            self.buf = self.d[self.p] as u32;
            self.p += 1;
            self.ct = if was_ff { 7 } else { 8 };
        }
        self.ct -= 1;
        Some((self.buf >> self.ct) & 1 == 1)
    }

    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | self.bit()? as u32;
        }
        Some(v)
    }

    /// Byte-aligns after a packet header.
    fn align(&mut self) {
        if self.buf == 0xFF && self.ct == 0 && self.p < self.d.len() {
            // A 0xFF ending the header is followed by a stuffed byte... only if bits remain.
        }
        if self.buf == 0xFF {
            // Next byte has a stuffed bit: consume it.
            if self.p < self.d.len() {
                self.p += 1;
            }
        }
        self.buf = 0;
        self.ct = 0;
    }
}

// ---------------------------------------------------------------------------
// Tile decomposition

#[derive(Clone)]
pub(crate) struct CodeBlock {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    included: bool,
    lblock: u32,
    zero_bp: u32,
    passes: u32,
    data: Vec<u8>,
    /// Lengths of terminated segments (for TERMALL / bypass) in pass groups.
    segs: Vec<(u32, u32)>, // (passes, bytes)
}

struct Precinct {
    /// Per subband: code-block index range in the band's block list and grid size.
    bands: Vec<(Vec<usize>, usize, usize)>,
    incl: Vec<TagTree>,
    zbp: Vec<TagTree>,
}

struct Band {
    kind: u8, // 0 LL, 1 HL, 2 LH, 3 HH
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    blocks: Vec<CodeBlock>,
    mb: u32,
    step: f32,
}

struct Resolution {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    bands: Vec<Band>,
    precincts: Vec<Precinct>,
    pw: usize,
    ppx: u32,
    ppy: u32,
}

struct TileComp {
    res: Vec<Resolution>,
}

#[inline]
fn ceil_div(a: i64, b: i64) -> i64 {
    (a + b - 1).div_euclid(b)
}

fn build_tile_comp(h: &Header, ci: usize, tx0: u32, ty0: u32, tx1: u32, ty1: u32) -> TileComp {
    let c = &h.comps[ci];
    let cod = &h.params.cod[ci];
    let qcd = &h.params.qcd[ci];
    let x0 = ceil_div(tx0 as i64, c.dx as i64) as i32;
    let y0 = ceil_div(ty0 as i64, c.dy as i64) as i32;
    let x1 = ceil_div(tx1 as i64, c.dx as i64) as i32;
    let y1 = ceil_div(ty1 as i64, c.dy as i64) as i32;
    let nl = cod.levels;
    let mut res = Vec::new();
    for r in 0..=nl {
        let sh = (nl - r) as i64;
        let d = 1i64 << sh;
        let rx0 = ceil_div(x0 as i64, d) as i32;
        let ry0 = ceil_div(y0 as i64, d) as i32;
        let rx1 = ceil_div(x1 as i64, d) as i32;
        let ry1 = ceil_div(y1 as i64, d) as i32;
        let (ppx, ppy) = cod.precincts.get(r as usize).copied().unwrap_or((15, 15));
        let pw = if rx1 > rx0 { (ceil_div(rx1 as i64, 1 << ppx) - (rx0 as i64 >> ppx)) as usize } else { 0 };
        let ph = if ry1 > ry0 { (ceil_div(ry1 as i64, 1 << ppy) - (ry0 as i64 >> ppy)) as usize } else { 0 };
        let kinds: &[u8] = if r == 0 { &[0] } else { &[1, 2, 3] };
        let mut bands = Vec::new();
        for &k in kinds {
            let (xob, yob) = match k {
                1 => (1, 0),
                2 => (0, 1),
                3 => (1, 1),
                _ => (0, 0),
            };
            let nb = if r == 0 { nl as i64 } else { (nl - r + 1) as i64 };
            let dd = 1i64 << nb;
            let off = if nb > 0 { 1i64 << (nb - 1) } else { 0 };
            let bx0 = ceil_div(x0 as i64 - off * xob, dd) as i32;
            let by0 = ceil_div(y0 as i64 - off * yob, dd) as i32;
            let bx1 = ceil_div(x1 as i64 - off * xob, dd) as i32;
            let by1 = ceil_div(y1 as i64 - off * yob, dd) as i32;
            // Quantisation.
            let bidx = if r == 0 { 0 } else { (3 * (r - 1) + k as u32) as usize };
            let (eps, mu) = match qcd.style {
                1 => {
                    let (e0, m0) = qcd.steps.first().copied().unwrap_or((8, 0));
                    let n_lev = if r == 0 { 0 } else { r - 1 };
                    let _ = n_lev;
                    // derived: eps_b = eps_0 - NL + nb
                    ((e0 as i64 - nl as i64 + nb).max(0) as u32, m0)
                }
                _ => qcd.steps.get(bidx).or(qcd.steps.last()).copied().unwrap_or((8, 0)),
            };
            let gain = match k {
                0 => 0,
                3 => 2,
                _ => 1,
            };
            let mb = (qcd.guard + eps).saturating_sub(1) + h.params.roi[ci];
            let rb = c.prec + gain;
            let step = if cod.reversible { 1.0 } else { 2f32.powi(rb as i32 - eps as i32) * (1.0 + mu as f32 / 2048.0) };
            bands.push(Band { kind: k, x0: bx0, y0: by0, x1: bx1, y1: by1, blocks: Vec::new(), mb, step });
        }
        // Code-blocks per precinct.
        let xcb = cod.xcb.min(if r == 0 { ppx } else { ppx.saturating_sub(1) });
        let ycb = cod.ycb.min(if r == 0 { ppy } else { ppy.saturating_sub(1) });
        let mut precincts = Vec::with_capacity(pw * ph);
        for py in 0..ph {
            for px in 0..pw {
                let mut pbands = Vec::new();
                let mut incl = Vec::new();
                let mut zbp = Vec::new();
                for band in bands.iter_mut() {
                    // Precinct area in band coordinates.
                    let (bppx, bppy) = if r == 0 { (ppx, ppy) } else { (ppx.saturating_sub(1), ppy.saturating_sub(1)) };
                    let prx0 = ((rx0 as i64 >> ppx) + px as i64) << bppx;
                    let pry0 = ((ry0 as i64 >> ppy) + py as i64) << bppy;
                    let prx1 = prx0 + (1i64 << bppx);
                    let pry1 = pry0 + (1i64 << bppy);
                    let ax0 = prx0.max(band.x0 as i64);
                    let ay0 = pry0.max(band.y0 as i64);
                    let ax1 = prx1.min(band.x1 as i64);
                    let ay1 = pry1.min(band.y1 as i64);
                    let mut idx = Vec::new();
                    let (mut gw, mut gh) = (0usize, 0usize);
                    if ax1 > ax0 && ay1 > ay0 {
                        let cbx0 = ax0 >> xcb;
                        let cby0 = ay0 >> ycb;
                        let cbx1 = ceil_div(ax1, 1 << xcb);
                        let cby1 = ceil_div(ay1, 1 << ycb);
                        gw = (cbx1 - cbx0) as usize;
                        gh = (cby1 - cby0) as usize;
                        for cy in cby0..cby1 {
                            for cx in cbx0..cbx1 {
                                let b = CodeBlock {
                                    x0: ((cx << xcb).max(ax0)) as i32,
                                    y0: ((cy << ycb).max(ay0)) as i32,
                                    x1: (((cx + 1) << xcb).min(ax1)) as i32,
                                    y1: (((cy + 1) << ycb).min(ay1)) as i32,
                                    included: false,
                                    lblock: 3,
                                    zero_bp: 0,
                                    passes: 0,
                                    data: Vec::new(),
                                    segs: Vec::new(),
                                };
                                idx.push(band.blocks.len());
                                band.blocks.push(b);
                            }
                        }
                    }
                    incl.push(TagTree::new(gw, gh));
                    zbp.push(TagTree::new(gw, gh));
                    pbands.push((idx, gw, gh));
                }
                precincts.push(Precinct { bands: pbands, incl, zbp });
            }
        }
        res.push(Resolution { x0: rx0, y0: ry0, x1: rx1, y1: ry1, bands, precincts, pw, ppx, ppy });
    }
    TileComp { res }
}

/// Reads one packet (header + body). `hdr` is the source of header bits
/// (tile data or packed headers), `body` the position of body data.
#[allow(clippy::too_many_arguments)]
fn read_packet(
    tc: &mut TileComp,
    r: usize,
    p: usize,
    layer: u32,
    data: &[u8],
    pos: &mut usize,
    packed: Option<(&[u8], &mut usize)>,
    sop: bool,
    eph: bool,
    cbstyle: u8,
) -> Option<()> {
    // SOP marker.
    if sop && *pos + 6 <= data.len() && data[*pos] == 0xFF && data[*pos + 1] == 0x91 {
        *pos += 6;
    }
    let (hdr_data, hdr_start) = match &packed {
        Some((ph, hp)) => (*ph, **hp),
        None => (data, *pos),
    };
    let mut bits = HeaderBits::new(hdr_data, hdr_start);
    let res = &mut tc.res[r];
    let Some(prec) = res.precincts.get_mut(p) else { return Some(()) };
    let present = bits.bit()?;
    let mut contrib: Vec<(usize, usize, u32)> = Vec::new(); // (band, block, bytes)
    if present {
        for (bi, (idx, gw, _gh)) in prec.bands.iter().enumerate() {
            for (k, &blk) in idx.iter().enumerate() {
                let (cx, cy) = (k % gw.max(&1), k / gw.max(&1));
                let cb = &mut res.bands[bi].blocks[blk];
                let included = if !cb.included {
                    prec.incl[bi].decode(cx, cy, layer as i32 + 1, &mut bits)?
                } else {
                    bits.bit()?
                };
                if !included {
                    continue;
                }
                if !cb.included {
                    // Zero bit-planes.
                    let mut t = 1;
                    while !prec.zbp[bi].decode(cx, cy, t, &mut bits)? {
                        t += 1;
                        if t > 64 {
                            return None;
                        }
                    }
                    cb.zero_bp = prec.zbp[bi].value(cx, cy) as u32;
                    cb.included = true;
                }
                // Number of passes.
                let np = if !bits.bit()? {
                    1
                } else if !bits.bit()? {
                    2
                } else {
                    let v = bits.bits(2)?;
                    if v < 3 {
                        3 + v
                    } else {
                        let v = bits.bits(5)?;
                        if v < 31 {
                            6 + v
                        } else {
                            37 + bits.bits(7)?
                        }
                    }
                };
                // Lblock increments.
                while bits.bit()? {
                    cb.lblock += 1;
                    if cb.lblock > 32 {
                        return None;
                    }
                }
                // Segment lengths.
                let termall = cbstyle & 0x04 != 0;
                let bypass = cbstyle & 0x01 != 0;
                let mut total = 0u32;
                if termall || bypass {
                    // Split passes into terminated segments.
                    let mut remaining = np;
                    let mut pass_idx = cb.passes;
                    while remaining > 0 {
                        let seg_passes = if termall {
                            1
                        } else {
                            // bypass: first segment ends after pass 10 (index 9), then MQ/raw alternate: raw segments hold 2 passes, MQ segments 1.
                            let max_here = if pass_idx < 10 {
                                10 - pass_idx
                            } else if (pass_idx - 10) % 3 == 0 {
                                2
                            } else {
                                1
                            };
                            max_here.min(remaining)
                        };
                        let nbits = cb.lblock + floor_log2(seg_passes);
                        let len = bits.bits(nbits)?;
                        cb.segs.push((seg_passes, len));
                        total += len;
                        remaining -= seg_passes;
                        pass_idx += seg_passes;
                    }
                } else {
                    let nbits = cb.lblock + floor_log2(np);
                    let len = bits.bits(nbits)?;
                    total = len;
                    cb.segs.push((np, len));
                }
                cb.passes += np;
                contrib.push((bi, blk, total));
            }
        }
    }
    bits.align();
    let mut hpos = bits.p;
    // EPH.
    if eph && hpos + 2 <= hdr_data.len() && hdr_data[hpos] == 0xFF && hdr_data[hpos + 1] == 0x92 {
        hpos += 2;
    }
    match packed {
        Some((_, hp)) => *hp = hpos,
        None => *pos = hpos,
    }
    // Body.
    for (bi, blk, len) in contrib {
        let len = len as usize;
        let start = (*pos).min(data.len());
        let end = (*pos + len).min(data.len());
        res.bands[bi].blocks[blk].data.extend_from_slice(&data[start..end]);
        *pos += len;
    }
    Some(())
}

fn floor_log2(v: u32) -> u32 {
    31 - v.max(1).leading_zeros()
}

// ---------------------------------------------------------------------------
// Inverse DWT
//
// Lifting on contiguous runs: a row's low and high samples are lifted as two
// separate halves before they are interleaved, and the vertical steps combine
// whole neighbouring rows, so both directions vectorise; the symmetric
// extension only touches the ends.

/// Symmetric extension of index `k` into `0..n`.
#[inline]
fn mirror(k: isize, n: isize) -> usize {
    let mut k = k;
    if k < 0 {
        k = -k;
    }
    if k >= n {
        k = 2 * (n - 1) - k;
    }
    k.clamp(0, n - 1) as usize
}

const A97: f32 = -1.586_134_3;
const B97: f32 = -0.052_980_118;
const G97: f32 = 0.882_911_1;
const D97: f32 = 0.443_506_87;
const K97: f32 = 1.230_174_1;

/// `dst -= c · (a + b)` over whole rows.
fn row_lift(dst: &mut [f32], a: &[f32], b: &[f32], c: f32) {
    use crate::codec::simd::F4;
    let n = dst.len().min(a.len()).min(b.len());
    let cv = F4::splat(c);
    let mut i = 0;
    while i + 4 <= n {
        let v = F4::load(&dst[i..]) - cv * (F4::load(&a[i..]) + F4::load(&b[i..]));
        v.store(&mut dst[i..]);
        i += 4;
    }
    while i < n {
        dst[i] -= c * (a[i] + b[i]);
        i += 1;
    }
}

/// The two wavelets, as sample types: `f32` runs the irreversible 9/7,
/// `i32` the reversible 5/3.
trait Wavelet: Copy + Default + Send + Sync {
    /// A lone sample at an odd coordinate.
    fn half(x: &mut [Self]);
    /// Scaling of the low (`true`) or high rows before the vertical steps.
    fn scale(x: &mut [Self], low: bool);
    /// The vertical lifting steps, each on low (`true`) or high rows.
    const STEPS: &'static [bool];
    /// Step `k` on row `dst` from its neighbours `a` and `b`.
    fn step(k: usize, dst: &mut [Self], a: &[Self], b: &[Self]);
}

impl Wavelet for f32 {
    fn half(x: &mut [f32]) {
        x.iter_mut().for_each(|v| *v /= 2.0);
    }
    fn scale(x: &mut [f32], low: bool) {
        let s = if low { K97 } else { 1.0 / K97 };
        x.iter_mut().for_each(|v| *v *= s);
    }
    const STEPS: &'static [bool] = &[true, false, true, false];
    fn step(k: usize, dst: &mut [f32], a: &[f32], b: &[f32]) {
        row_lift(dst, a, b, [D97, G97, B97, A97][k]);
    }
}

impl Wavelet for i32 {
    fn half(x: &mut [i32]) {
        x.iter_mut().for_each(|v| *v /= 2);
    }
    fn scale(_: &mut [i32], _: bool) {}
    const STEPS: &'static [bool] = &[true, false];
    fn step(k: usize, dst: &mut [i32], a: &[i32], b: &[i32]) {
        if k == 0 {
            for ((d, &l), &r) in dst.iter_mut().zip(a).zip(b) {
                *d -= (l + r + 2) >> 2;
            }
        } else {
            for ((d, &l), &r) in dst.iter_mut().zip(a).zip(b) {
                *d += (l + r) >> 1;
            }
        }
    }
}

/// Rows of a subband, or of the previous resolution still held as its
/// low and high rows (`split`: the parity of the low rows), with the
/// band's origin.
#[derive(Clone, Copy)]
struct Sub<'a, T> {
    a: &'a [T],
    b: &'a [T],
    split: Option<usize>,
    w: usize,
    x0: i64,
    y0: i64,
}

impl<'a, T: Copy> Sub<'a, T> {
    fn band(buf: &'a [T], w: usize, x0: i64, y0: i64) -> Self {
        Sub { a: buf, b: &[], split: None, w, x0, y0 }
    }

    /// Row `i` of the band (counted from its origin).
    fn row(&self, i: i64) -> Option<&'a [T]> {
        if i < 0 || self.w == 0 {
            return None;
        }
        let i = i as usize;
        let (buf, k) = match self.split {
            None => (self.a, i),
            Some(se) if i % 2 == se => (self.a, (i - se) / 2),
            Some(se) => (self.b, (i - (1 - se)) / 2),
        };
        buf.get(k * self.w..(k + 1) * self.w)
    }
}

/// `dst` holds the samples at positions `par`, `par + 2`… of an `n`-sample
/// signal, `src` the others: `f` updates runs of `dst` from their left and
/// right neighbours in `src` (mirrored at the ends).
fn lift_split<T: Copy>(dst: &mut [T], src: &[T], par: usize, n: usize, f: impl Fn(&mut [T], &[T], &[T])) {
    let (nd, ns) = (dst.len(), src.len());
    if nd == 0 || ns == 0 {
        return;
    }
    // Neighbours of dst[i] are src[i + d] and src[i + d + 1].
    let d: isize = if par == 0 { -1 } else { 0 };
    let lo = (-d) as usize;
    let hi = ((ns as isize - 1 - d).min(nd as isize)).max(lo as isize) as usize;
    if lo < hi {
        let (a0, b0) = ((lo as isize + d) as usize, (lo as isize + d + 1) as usize);
        f(&mut dst[lo..hi], &src[a0..a0 + hi - lo], &src[b0..b0 + hi - lo]);
    }
    let sp = 1 - par;
    for i in (0..lo.min(nd)).chain(hi.max(lo.min(nd))..nd) {
        let x = (par + 2 * i) as isize;
        let l = (mirror(x - 1, n as isize) - sp) / 2;
        let r = (mirror(x + 1, n as isize) - sp) / 2;
        if l < ns && r < ns {
            f(&mut dst[i..i + 1], &src[l..l + 1], &src[r..r + 1]);
        }
    }
}

/// Copies `n` samples of `row` from column `c0` into `out` (zeros where the
/// band has none).
fn gather<T: Copy + Default>(out: &mut Vec<T>, row: Option<&[T]>, c0: i64, n: usize) {
    out.clear();
    match row {
        Some(r) if c0 >= 0 && c0 as usize + n <= r.len() => out.extend_from_slice(&r[c0 as usize..c0 as usize + n]),
        Some(r) => out.extend((0..n as i64).map(|k| if c0 + k >= 0 { r.get((c0 + k) as usize).copied().unwrap_or_default() } else { T::default() })),
        None => out.resize(n, T::default()),
    }
}

/// Horizontal synthesis of one row from its low and high samples (lifted
/// as two contiguous halves, then interleaved).
fn hsynth<T: Wavelet>(out: &mut [T], l: &mut [T], h: &mut [T], x0: i32) {
    let n = out.len();
    let se = (x0 & 1) as usize;
    if n == 1 {
        if l.len() == 1 {
            out[0] = l[0];
        } else if h.len() == 1 {
            T::half(h);
            out[0] = h[0];
        }
        return;
    }
    T::scale(l, true);
    T::scale(h, false);
    for (k, &low) in T::STEPS.iter().enumerate() {
        if low {
            lift_split(l, h, se, n, |d, a, b| T::step(k, d, a, b));
        } else {
            lift_split(h, l, 1 - se, n, |d, a, b| T::step(k, d, a, b));
        }
    }
    for (o, &v) in out.iter_mut().skip(se).step_by(2).zip(l.iter()) {
        *o = v;
    }
    for (o, &v) in out.iter_mut().skip(1 - se).step_by(2).zip(h.iter()) {
        *o = v;
    }
}

/// Synthesises resolution `res` from the previous one (`ll`) and its three
/// subbands: the vertically low and high rows are built and transformed
/// horizontally, then lifted against each other vertically (whole rows at a
/// time, vectorised). Returns them still apart (low rows, high rows, parity
/// of the low rows), or the single row of a one-row resolution. Every pass
/// runs on all cores.
#[allow(clippy::type_complexity)]
fn synth<T: Wavelet>(res: &Resolution, ll: Sub<'_, T>, hl: Sub<'_, T>, lh: Sub<'_, T>, hh: Sub<'_, T>) -> (Vec<T>, Vec<T>, Option<usize>) {
    use crate::codec::par_bands;
    let (nw, nh) = ((res.x1 - res.x0).max(0) as usize, (res.y1 - res.y0).max(0) as usize);
    if nw == 0 || nh == 0 {
        return (Vec::new(), Vec::new(), None);
    }
    let se = (res.y0 & 1) as usize;
    let ne = if se == 0 { nh.div_ceil(2) } else { nh / 2 };
    let no = nh - ne;
    let xl = (res.x0 & 1) as usize;
    let nl = if xl == 0 { nw.div_ceil(2) } else { nw / 2 };
    let (rx0, ry0) = (res.x0 as i64, res.y0 as i64);
    let build = |n: usize, par: usize, lo: Sub<'_, T>, hi: Sub<'_, T>| -> Vec<T> {
        let mut v = vec![T::default(); n * nw];
        par_bands(&mut v, nw, 16, |i0, band| {
            let (mut l, mut h) = (Vec::with_capacity(nl), Vec::with_capacity(nw - nl));
            for (di, row) in band.chunks_mut(nw).enumerate() {
                let ay = ry0 + (par + 2 * (i0 + di)) as i64;
                gather(&mut l, lo.row((ay >> 1) - lo.y0), ((rx0 + xl as i64) >> 1) - lo.x0, nl);
                gather(&mut h, hi.row((ay >> 1) - hi.y0), ((rx0 + 1 - xl as i64) >> 1) - hi.x0, nw - nl);
                hsynth(row, &mut l, &mut h, res.x0);
                if nh > 1 {
                    T::scale(row, par == se);
                }
            }
        });
        v
    };
    let mut e = build(ne, se, ll, hl);
    let mut o = build(no, 1 - se, lh, hh);
    if nh == 1 {
        if ne == 1 {
            return (e, Vec::new(), None);
        }
        T::half(&mut o);
        return (o, Vec::new(), None);
    }
    fn vstep<T: Wavelet>(k: usize, dst: &mut [T], src: &[T], par: usize, nw: usize, nh: usize) {
        par_bands(dst, nw, 16, |i0, band| {
            for (di, row) in band.chunks_mut(nw).enumerate() {
                let m = (par + 2 * (i0 + di)) as isize;
                let sp = 1 - par;
                let l = (mirror(m - 1, nh as isize) - sp) / 2;
                let r = (mirror(m + 1, nh as isize) - sp) / 2;
                T::step(k, row, &src[l * nw..(l + 1) * nw], &src[r * nw..(r + 1) * nw]);
            }
        });
    }
    for (k, &low) in T::STEPS.iter().enumerate() {
        if low {
            vstep(k, &mut e, &o, se, nw, nh);
        } else {
            vstep(k, &mut o, &e, 1 - se, nw, nh);
        }
    }
    (e, o, Some(se))
}

/// Interleaves low rows `e` and high rows `o` (low rows at parity `se`),
/// converting the samples.
fn interleave_rows<T: Copy + Sync, U: Copy + Default + Send>(e: &[T], o: &[T], se: usize, nw: usize, nh: usize, conv: impl Fn(T) -> U + Sync) -> Vec<U> {
    let mut out = vec![U::default(); nw * nh];
    crate::codec::par_bands(&mut out, nw, 32, |y0, band| {
        for (dy, row) in band.chunks_mut(nw).enumerate() {
            let m = y0 + dy;
            let (src, i) = if m % 2 == se { (e, (m - se) / 2) } else { (o, (m - (1 - se)) / 2) };
            for (d, &v) in row.iter_mut().zip(&src[i * nw..(i + 1) * nw]) {
                *d = conv(v);
            }
        }
    });
    out
}

/// A tile component's subbands, in reconstruction order: real-valued
/// (9/7) or integer (5/3).
enum Bands {
    F(Vec<Vec<f32>>),
    I(Vec<Vec<i32>>),
}

/// Reconstructs a tile component from its subbands (up to `max_r`).
fn reconstruct(tc: &TileComp, bands: &Bands, max_r: usize) -> (Vec<f32>, usize, usize) {
    fn run<T: Wavelet, U: Copy + Default + Send>(tc: &TileComp, bufs: &[Vec<T>], max_r: usize, conv: impl Fn(T) -> U + Sync) -> (Vec<U>, usize, usize) {
        let r0 = &tc.res[0];
        let mut w = (r0.x1 - r0.x0).max(0) as usize;
        let mut h = (r0.y1 - r0.y0).max(0) as usize;
        let mut cur: Option<(Vec<T>, Vec<T>, Option<usize>)> = None;
        for r in 1..=max_r {
            let (res, prev) = (&tc.res[r], &tc.res[r - 1]);
            let bi = 1 + (r - 1) * 3;
            let sub = |k: usize| {
                let b = &res.bands[k];
                Sub::band(&bufs[bi + k][..], (b.x1 - b.x0).max(0) as usize, b.x0 as i64, b.y0 as i64)
            };
            let (px0, py0) = (prev.x0 as i64, prev.y0 as i64);
            let ll = match &cur {
                None => Sub::band(&bufs[0][..], w, px0, py0),
                Some((a, b, split)) => Sub { a, b, split: *split, w, x0: px0, y0: py0 },
            };
            let next = synth(res, ll, sub(0), sub(1), sub(2));
            cur = Some(next);
            w = (res.x1 - res.x0).max(0) as usize;
            h = (res.y1 - res.y0).max(0) as usize;
        }
        let out = match cur {
            None => bufs[0].iter().map(|&v| conv(v)).collect(),
            Some((a, _, None)) => a.into_iter().map(conv).collect(),
            Some((e, o, Some(se))) => interleave_rows(&e, &o, se, w, h, conv),
        };
        (out, w, h)
    }
    match bands {
        Bands::F(b) => run(tc, b, max_r, |v| v),
        Bands::I(b) => run(tc, b, max_r, |v| v as f32),
    }
}

/// Inverse component transform in place: RCT (`rev`) or ICT.
fn inverse_mct(p0: &mut [f32], p1: &mut [f32], p2: &mut [f32], rev: bool) {
    use crate::codec::simd::F4;
    let n = p0.len().min(p1.len()).min(p2.len());
    let mut i = 0;
    if !rev {
        while i + 4 <= n {
            let (y0, y1, y2) = (F4::load(&p0[i..]), F4::load(&p1[i..]), F4::load(&p2[i..]));
            (y0 + F4::splat(1.402) * y2).store(&mut p0[i..]);
            (y0 - F4::splat(0.344_13) * y1 - F4::splat(0.714_14) * y2).store(&mut p1[i..]);
            (y0 + F4::splat(1.772) * y1).store(&mut p2[i..]);
            i += 4;
        }
    }
    for i in i..n {
        let (y0, y1, y2) = (p0[i], p1[i], p2[i]);
        let (r, g, b) = if rev {
            let g = y0 - ((y1 + y2) / 4.0).floor();
            (y2 + g, g, y1 + g)
        } else {
            (y0 + 1.402 * y2, y0 - 0.344_13 * y1 - 0.714_14 * y2, y0 + 1.772 * y1)
        };
        p0[i] = r;
        p1[i] = g;
        p2[i] = b;
    }
}

/// One code block for Tier-1: data, segments, size, band kind, magnitude
/// bits, zero bit planes, passes, style; then ROI shift, reversibility and
/// step for the dequantisation.
type BlockJob<'a> = (&'a [u8], &'a [(u32, u32)], usize, usize, u8, u32, u32, u32, u8, u32, bool, f32);

/// Dequantised code-block samples.
enum Coefs {
    F(Vec<f32>),
    I(Vec<i32>),
}

/// Tier-1 decodes and dequantises code blocks on all cores (each job is
/// independent).
fn decode_blocks(jobs: &[BlockJob<'_>]) -> Vec<Coefs> {
    let run = |j: &BlockJob<'_>| {
        let roi = j.9;
        let mut v = t1::decode_block(j.0, j.1, j.2, j.3, j.4, j.5, j.6, j.7, j.8);
        for v in v.iter_mut() {
            if roi > 0 {
                let mag = v.unsigned_abs();
                if mag >= (1u32 << roi.min(30)) {
                    *v = v.signum() * (mag >> roi) as i32;
                }
            }
        }
        if j.10 {
            v.iter_mut().for_each(|v| *v /= 2);
            Coefs::I(v)
        } else {
            let step = j.11;
            Coefs::F(v.into_iter().map(|v| v as f32 * step / 2.0).collect())
        }
    };
    crate::codec::par_map(jobs, run)
}

pub fn decode(data: &[u8], opts: &JpxOptions) -> Result<JpxImage, JpxError> {
    let (cs, info) = parse_container(data)?;
    let (h, mut p) = parse_main_header(cs)?;
    let nc = h.comps.len();
    if nc == 0 {
        return err("no components");
    }
    let iw = h.x1.saturating_sub(h.x0) as u64;
    let ih = h.y1.saturating_sub(h.y0) as u64;
    if iw == 0 || ih == 0 || iw * ih * nc as u64 > MAX_SAMPLES {
        return err("bad image size");
    }
    let min_levels = h.params.cod.iter().map(|c| c.levels).min().unwrap_or(0);
    let reduce = (opts.reduce as u32).min(min_levels);
    let ntx = ceil_div(h.x1 as i64 - h.tx0 as i64, h.tw as i64).max(0) as u32;
    let nty = ceil_div(h.y1 as i64 - h.ty0 as i64, h.th as i64).max(0) as u32;
    let ntiles = (ntx as u64 * nty as u64).min(1 << 20) as usize;
    // Collect tile-part data per tile.
    let mut tile_data: Vec<Vec<u8>> = vec![Vec::new(); ntiles];
    let mut tile_ppt: Vec<Vec<u8>> = vec![Vec::new(); ntiles];
    let mut tile_params: Vec<Option<TileParams>> = vec![None; ntiles];
    while p + 12 <= cs.len() && cs[p] == 0xFF && cs[p + 1] == 0x90 {
        let lsot = rd16(cs, p + 2) as usize;
        let isot = rd16(cs, p + 4) as usize;
        let psot = rd32(cs, p + 6) as usize;
        let start = p;
        let end = if psot == 0 { cs.len() } else { (p + psot).min(cs.len()) };
        p += 2 + lsot;
        // Tile-part header markers until SOD.
        let mut params = tile_params.get(isot).cloned().flatten().unwrap_or_else(|| h.params.clone());
        while p + 4 <= end && cs[p] == 0xFF && cs[p + 1] != 0x93 {
            let m = cs[p + 1];
            let len = rd16(cs, p + 2) as usize;
            if len < 2 {
                break;
            }
            let seg = &cs[(p + 4).min(end)..(p + 2 + len).min(end).max((p + 4).min(end))];
            match m {
                0x52 if seg.len() >= 5 => {
                    let scod = seg[0];
                    params.sop = scod & 2 != 0;
                    params.eph = scod & 4 != 0;
                    params.order = seg[1];
                    params.layers = rd16(seg, 2).max(1);
                    params.mct = seg[4] != 0;
                    let mut body = seg[5..].to_vec();
                    if scod & 1 == 0 {
                        body.truncate(5);
                    }
                    for c in params.cod.iter_mut() {
                        parse_cod_body(&body, c, true);
                    }
                }
                0x53 => {
                    let (ci, o) = if nc < 257 { (seg.first().copied().unwrap_or(0) as usize, 1) } else { (rd16(seg, 0) as usize, 2) };
                    if ci < nc && seg.len() > o {
                        let mut body = seg[o + 1..].to_vec();
                        if seg[o] & 1 == 0 {
                            body.truncate(5);
                        }
                        parse_cod_body(&body, &mut params.cod[ci], false);
                    }
                }
                0x5C => {
                    let q = parse_qcd_body(seg);
                    for c in params.qcd.iter_mut() {
                        *c = q.clone();
                    }
                }
                0x5D => {
                    let (ci, o) = if nc < 257 { (seg.first().copied().unwrap_or(0) as usize, 1) } else { (rd16(seg, 0) as usize, 2) };
                    if ci < nc {
                        params.qcd[ci] = parse_qcd_body(&seg[o.min(seg.len())..]);
                    }
                }
                0x61 => {
                    if isot < ntiles && !seg.is_empty() {
                        tile_ppt[isot].extend_from_slice(&seg[1..]);
                    }
                }
                _ => {}
            }
            p += 2 + len;
        }
        if p + 2 <= end && cs[p] == 0xFF && cs[p + 1] == 0x93 {
            p += 2;
        }
        if isot < ntiles {
            tile_data[isot].extend_from_slice(&cs[p.min(end)..end]);
            tile_params[isot] = Some(params);
        }
        p = end;
        if p <= start {
            break;
        }
    }
    // Output planes per component at (reduced) component resolution.
    let mut planes: Vec<Vec<f32>> = Vec::with_capacity(nc);
    let mut plane_dims: Vec<(i64, i64, usize, usize)> = Vec::new();
    for c in &h.comps {
        let sh = 1i64 << reduce;
        let cx0 = ceil_div(ceil_div(h.x0 as i64, c.dx as i64), sh);
        let cy0 = ceil_div(ceil_div(h.y0 as i64, c.dy as i64), sh);
        let cx1 = ceil_div(ceil_div(h.x1 as i64, c.dx as i64), sh);
        let cy1 = ceil_div(ceil_div(h.y1 as i64, c.dy as i64), sh);
        let w = (cx1 - cx0).max(0) as usize;
        let hh = (cy1 - cy0).max(0) as usize;
        planes.push(vec![0f32; w * hh]);
        plane_dims.push((cx0, cy0, w, hh));
    }
    let mut ppm_pos = 0usize;
    for t in 0..ntiles {
        let Some(params) = tile_params[t].clone() else { continue };
        let (tix, tiy) = ((t as u32) % ntx.max(1), (t as u32) / ntx.max(1));
        let tx0 = (h.tx0 + tix * h.tw).max(h.x0);
        let ty0 = (h.ty0 + tiy * h.th).max(h.y0);
        let tx1 = (h.tx0 + (tix + 1) * h.tw).min(h.x1);
        let ty1 = (h.ty0 + (tiy + 1) * h.th).min(h.y1);
        if tx1 <= tx0 || ty1 <= ty0 {
            continue;
        }
        let mut hh = Header { params: params.clone(), comps: h.comps.clone(), ppm: Vec::new(), ..h };
        hh.params = params.clone();
        let mut tcs: Vec<TileComp> = (0..nc).map(|ci| build_tile_comp(&hh, ci, tx0, ty0, tx1, ty1)).collect();
        // Packets.
        let data = &tile_data[t];
        let mut pos = 0usize;
        let ppt = &tile_ppt[t];
        let mut ppt_pos = 0usize;
        let order = packet_order(&tcs, &hh, params.order, params.layers, tx0, ty0);
        for (l, r, ci, pi) in order {
            let cbstyle = params.cod[ci].cbstyle;
            let packed: Option<(&[u8], &mut usize)> = if !h.ppm.is_empty() {
                Some((&h.ppm[..], &mut ppm_pos))
            } else if !ppt.is_empty() {
                Some((&ppt[..], &mut ppt_pos))
            } else {
                None
            };
            let ok = read_packet(&mut tcs[ci], r, pi, l, data, &mut pos, packed, params.sop, params.eph, cbstyle).is_some();
            if !ok {
                break;
            }
            if pos > data.len() {
                break;
            }
        }
        // Tier-1 on all code blocks of the tile at once, then
        // reconstruction per component (in parallel).
        let mut jobs = Vec::new();
        let mut places = Vec::new();
        for (ci, tc) in tcs.iter().enumerate() {
            let cod = &params.cod[ci];
            let max_r = (cod.levels - reduce) as usize;
            let mut bi = 0;
            for r in 0..=max_r {
                for band in &tc.res[r].bands {
                    for cb in &band.blocks {
                        if cb.passes == 0 || cb.data.is_empty() {
                            continue;
                        }
                        let (cw, ch) = ((cb.x1 - cb.x0) as usize, (cb.y1 - cb.y0) as usize);
                        jobs.push((&cb.data[..], &cb.segs[..], cw, ch, band.kind, band.mb, cb.zero_bp, cb.passes, cod.cbstyle, params.roi[ci], cod.reversible, band.step));
                        places.push((ci, bi, (cb.x0 - band.x0) as usize, (cb.y0 - band.y0) as usize, cw, ch, (band.x1 - band.x0).max(0) as usize));
                    }
                    bi += 1;
                }
            }
        }
        let decoded = decode_blocks(&jobs);
        let mut comp_bufs: Vec<Bands> = tcs
            .iter()
            .enumerate()
            .map(|(ci, tc)| {
                let max_r = (params.cod[ci].levels - reduce) as usize;
                let sizes = (0..=max_r).flat_map(|r| tc.res[r].bands.iter().map(|b| ((b.x1 - b.x0).max(0) * (b.y1 - b.y0).max(0)) as usize));
                if params.cod[ci].reversible {
                    Bands::I(sizes.map(|n| vec![0; n]).collect())
                } else {
                    Bands::F(sizes.map(|n| vec![0.0; n]).collect())
                }
            })
            .collect();
        // Blocks into their bands, one thread per component.
        std::thread::scope(|s| {
            for (ci, bufs) in comp_bufs.iter_mut().enumerate() {
                let (places, decoded) = (&places, &decoded);
                s.spawn(move || {
                    for (&(pc, bi, ox, oy, cw, ch, bw), coefs) in places.iter().zip(decoded) {
                        if pc != ci || cw == 0 {
                            continue;
                        }
                        fn put<T: Copy>(buf: &mut [T], coefs: &[T], ox: usize, oy: usize, cw: usize, ch: usize, bw: usize) {
                            for (y, src) in coefs.chunks_exact(cw).take(ch).enumerate() {
                                let o = (oy + y) * bw + ox;
                                if let Some(dst) = buf.get_mut(o..o + cw) {
                                    dst.copy_from_slice(src);
                                }
                            }
                        }
                        match (&mut *bufs, coefs) {
                            (Bands::F(b), Coefs::F(c)) => put(&mut b[bi], c, ox, oy, cw, ch, bw),
                            (Bands::I(b), Coefs::I(c)) => put(&mut b[bi], c, ox, oy, cw, ch, bw),
                            _ => {}
                        }
                    }
                });
            }
        });
        let mut comp_out: Vec<(Vec<f32>, usize, usize, i32, i32)> = tcs
            .iter()
            .zip(&comp_bufs)
            .enumerate()
            .map(|(ci, (tc, bufs))| {
                let cod = &params.cod[ci];
                let max_r = (cod.levels - reduce) as usize;
                let (out, w, hgt) = reconstruct(tc, bufs, max_r);
                (out, w, hgt, tc.res[max_r].x0, tc.res[max_r].y0)
            })
            .collect();
        // Multiple component transform.
        if params.mct && nc >= 3 && comp_out[0].0.len() == comp_out[1].0.len() && comp_out[1].0.len() == comp_out[2].0.len() {
            let n = comp_out[0].0.len();
            let rev = params.cod[0].reversible;
            let (a, rest) = comp_out.split_at_mut(1);
            let (b, c) = rest.split_at_mut(1);
            let chunk = n.div_ceil(crate::codec::threads()).max(1 << 16);
            std::thread::scope(|s| {
                for ((p0, p1), p2) in a[0].0.chunks_mut(chunk).zip(b[0].0.chunks_mut(chunk)).zip(c[0].0.chunks_mut(chunk)) {
                    s.spawn(move || inverse_mct(p0, p1, p2, rev));
                }
            });
        }
        // Place into planes.
        for (ci, (out, w, hgt, rx0, ry0)) in comp_out.into_iter().enumerate() {
            let (px0, py0, pw, ph) = plane_dims[ci];
            if (rx0 as i64, ry0 as i64, w, hgt) == (px0, py0, pw, ph) && out.len() == pw * ph {
                // The tile is the whole plane.
                planes[ci] = out;
                continue;
            }
            // Columns of the tile inside the plane.
            let gx0 = (rx0 as i64 - px0).max(0);
            let gx1 = (rx0 as i64 + w as i64 - px0).min(pw as i64);
            if gx1 <= gx0 {
                continue;
            }
            let sx = (gx0 - (rx0 as i64 - px0)) as usize;
            let n = (gx1 - gx0) as usize;
            for y in 0..hgt {
                let gy = ry0 as i64 + y as i64 - py0;
                if gy < 0 || gy >= ph as i64 {
                    continue;
                }
                let d = gy as usize * pw + gx0 as usize;
                planes[ci][d..d + n].copy_from_slice(&out[y * w + sx..y * w + sx + n]);
            }
        }
    }
    // Convert to 8-bit with DC level shift.
    let mut planes8: Vec<Vec<u8>> = Vec::with_capacity(nc);
    for (ci, c) in h.comps.iter().enumerate() {
        let shift = if c.signed { 0.0 } else { (1u64 << (c.prec - 1)) as f32 };
        let maxv = ((1u64 << c.prec) - 1) as f32;
        let minv = if c.signed { -((1u64 << (c.prec - 1)) as f32) } else { 0.0 };
        let off = if c.signed { (1u64 << (c.prec - 1)) as f32 } else { 0.0 };
        let scale = 255.0 / maxv;
        let src = &planes[ci];
        let mut dst = vec![0u8; src.len()];
        let chunk = src.len().div_ceil(crate::codec::threads()).max(1 << 16);
        std::thread::scope(|s| {
            for (d, sv) in dst.chunks_mut(chunk).zip(src.chunks(chunk)) {
                s.spawn(move || {
                    if c.signed || c.prec > 24 {
                        for (o, &v) in d.iter_mut().zip(sv) {
                            let s = (v + shift).round().clamp(minv, if c.signed { maxv - off } else { maxv }) + off;
                            *o = (s * scale + 0.5).clamp(0.0, 255.0) as u8;
                        }
                    } else {
                        // Clamped first, the value is not negative: rounding is
                        // truncation of v + ½ (vectorises, unlike round()).
                        for (o, &v) in d.iter_mut().zip(sv) {
                            // max() first: a NaN becomes 0, so both values
                            // below are finite and in range.
                            let s = (v + shift).max(0.0).min(maxv) + 0.5;
                            // SAFETY: 0.5 ≤ s ≤ maxv + 0.5 ≤ 2²⁴ + 0.5.
                            let s = unsafe { s.to_int_unchecked::<i32>() } as f32;
                            // SAFETY: 0.5 ≤ s · scale + 0.5 ≤ 255.5.
                            *o = unsafe { (s * scale + 0.5).to_int_unchecked::<i32>() } as u8;
                        }
                    }
                });
            }
        });
        planes8.push(dst);
    }
    // Output geometry: full (reduced) image size; upsample subsampled components.
    let sh = 1i64 << reduce;
    let ox0 = ceil_div(h.x0 as i64, sh);
    let oy0 = ceil_div(h.y0 as i64, sh);
    let ow = (ceil_div(h.x1 as i64, sh) - ox0).max(1) as usize;
    let oh = (ceil_div(h.y1 as i64, sh) - oy0).max(1) as usize;
    let sample = |ci: usize, x: usize, y: usize| -> u8 {
        let c = &h.comps[ci];
        let (px0, py0, pw, ph) = plane_dims[ci];
        let gx = ((ox0 + x as i64) / c.dx as i64 - px0).clamp(0, pw as i64 - 1) as usize;
        let gy = ((oy0 + y as i64) / c.dy as i64 - py0).clamp(0, ph as i64 - 1) as usize;
        if pw == 0 || ph == 0 {
            return 0;
        }
        planes8[ci][gy * pw + gx]
    };
    // Channel selection: palette / alpha.
    let alpha_idx = info.alpha_channel.map(|a| a as usize).filter(|&a| a < nc && nc > 1);
    if let Some((depths, entries)) = &info.palette {
        let ncol = depths.len();
        let mut data = vec![0u8; ow * oh * ncol];
        for y in 0..oh {
            for x in 0..ow {
                let idx = sample(0, x, y) as usize; // palette index (8-bit precision assumed)
                let raw_idx = {
                    let c = &h.comps[0];
                    if c.prec != 8 {
                        (idx as f32 * ((1u64 << c.prec) - 1) as f32 / 255.0).round() as usize
                    } else {
                        idx
                    }
                };
                for k in 0..ncol {
                    let bits = (depths[k] & 0x7F) as u32 + 1;
                    let v = entries[k].get(raw_idx).copied().unwrap_or(0);
                    let v8 = if bits == 8 { v as u8 } else { ((v as f32) * 255.0 / ((1u64 << bits) - 1) as f32).round() as u8 };
                    data[(y * ow + x) * ncol + k] = v8;
                }
            }
        }
        let cs = match ncol {
            1 => JpxColorSpace::Gray,
            4 => JpxColorSpace::Cmyk,
            _ => JpxColorSpace::Rgb,
        };
        return Ok(JpxImage { width: ow as u32, height: oh as u32, components: ncol as u16, colorspace: cs, data, alpha: None });
    }
    let color_idx: Vec<usize> = (0..nc).filter(|&i| Some(i) != alpha_idx).collect();
    let ncol = color_idx.len().max(1);
    let mut data = vec![0u8; ow * oh * ncol];
    // Source column of each output column, and source row of each row, per
    // component (identity unless subsampled or offset).
    let maps: Vec<(Vec<usize>, Vec<usize>)> = (0..nc)
        .map(|ci| {
            let c = &h.comps[ci];
            let (px0, py0, pw, ph) = plane_dims[ci];
            let xs = (0..ow).map(|x| ((ox0 + x as i64) / c.dx as i64 - px0).clamp(0, (pw as i64 - 1).max(0)) as usize).collect();
            let ys = (0..oh).map(|y| ((oy0 + y as i64) / c.dy as i64 - py0).clamp(0, (ph as i64 - 1).max(0)) as usize).collect();
            (xs, ys)
        })
        .collect();
    if !color_idx.is_empty() {
        crate::codec::par_bands(&mut data, ow * ncol, 16, |y0, band| {
            for (dy, row) in band.chunks_mut(ow * ncol).enumerate() {
                let y = y0 + dy;
                for (k, &ci) in color_idx.iter().enumerate() {
                    let (pw, ph) = (plane_dims[ci].2, plane_dims[ci].3);
                    if pw == 0 || ph == 0 {
                        continue;
                    }
                    let (xs, ys) = &maps[ci];
                    let src = &planes8[ci][ys[y] * pw..(ys[y] + 1) * pw];
                    if xs.len() == pw && xs.first() == Some(&0) && xs.last() == Some(&(pw - 1)) {
                        // One sample per column.
                        for (o, &v) in row[k..].iter_mut().step_by(ncol).zip(src) {
                            *o = v;
                        }
                    } else {
                        for (o, &gx) in row[k..].iter_mut().step_by(ncol).zip(xs) {
                            *o = src[gx];
                        }
                    }
                }
            }
        });
    }
    let mut cs = info.colorspace.unwrap_or(match ncol {
        1 => JpxColorSpace::Gray,
        4 => JpxColorSpace::Cmyk,
        _ => JpxColorSpace::Rgb,
    });
    if cs == JpxColorSpace::Ycc && ncol >= 3 {
        for px in data.chunks_exact_mut(ncol) {
            let (yy, cb, cr) = (px[0] as f32, px[1] as f32 - 128.0, px[2] as f32 - 128.0);
            px[0] = (yy + 1.402 * cr).round().clamp(0.0, 255.0) as u8;
            px[1] = (yy - 0.344_136 * cb - 0.714_136 * cr).round().clamp(0.0, 255.0) as u8;
            px[2] = (yy + 1.772 * cb).round().clamp(0.0, 255.0) as u8;
        }
        cs = JpxColorSpace::Rgb;
    }
    let alpha = alpha_idx.map(|ai| {
        let mut a = vec![0u8; ow * oh];
        for y in 0..oh {
            for x in 0..ow {
                a[y * ow + x] = sample(ai, x, y);
            }
        }
        a
    });
    Ok(JpxImage { width: ow as u32, height: oh as u32, components: ncol as u16, colorspace: cs, data, alpha })
}

/// Builds the packet sequence (layer, resolution, component, precinct).
fn packet_order(tcs: &[TileComp], h: &Header, order: u8, layers: u32, _tx0: u32, _ty0: u32) -> Vec<(u32, usize, usize, usize)> {
    let nc = tcs.len();
    let maxr = tcs.iter().map(|t| t.res.len()).max().unwrap_or(0);
    let layers = layers.min(1024);
    let mut v = Vec::new();
    match order {
        0 => {
            for l in 0..layers {
                for r in 0..maxr {
                    for c in 0..nc {
                        if r < tcs[c].res.len() {
                            for p in 0..tcs[c].res[r].precincts.len() {
                                v.push((l, r, c, p));
                            }
                        }
                    }
                }
            }
        }
        1 => {
            for r in 0..maxr {
                for l in 0..layers {
                    for c in 0..nc {
                        if r < tcs[c].res.len() {
                            for p in 0..tcs[c].res[r].precincts.len() {
                                v.push((l, r, c, p));
                            }
                        }
                    }
                }
            }
        }
        _ => {
            // Position-driven orders: sort precincts by their reference-grid origin.
            let mut items: Vec<(i64, i64, usize, usize, usize)> = Vec::new(); // (y, x, r, c, p)
            for c in 0..nc {
                let comp = &h.comps[c];
                let nl = (tcs[c].res.len() - 1) as u32;
                for (r, res) in tcs[c].res.iter().enumerate() {
                    for p in 0..res.precincts.len() {
                        let px = p % res.pw.max(1);
                        let py = p / res.pw.max(1);
                        let sh = nl - r as u32;
                        let gx = (((res.x0 as i64 >> res.ppx) + px as i64) << res.ppx).max(res.x0 as i64);
                        let gy = (((res.y0 as i64 >> res.ppy) + py as i64) << res.ppy).max(res.y0 as i64);
                        let rx = (gx << sh) * comp.dx as i64;
                        let ry = (gy << sh) * comp.dy as i64;
                        items.push((ry, rx, r, c, p));
                    }
                }
            }
            match order {
                2 => items.sort_by_key(|&(y, x, r, c, _)| (r, y, x, c)),
                3 => items.sort_by_key(|&(y, x, r, c, _)| (y, x, c, r)),
                _ => items.sort_by_key(|&(y, x, r, c, _)| (c, y, x, r)),
            }
            for (_, _, r, c, p) in items {
                for l in 0..layers {
                    v.push((l, r, c, p));
                }
            }
        }
    }
    v
}
