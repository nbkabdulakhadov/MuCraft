//! JPEG decoder (ITU-T T.81): baseline, extended (8/12-bit) and progressive
//! Huffman coding, restart intervals, arbitrary sampling factors, Adobe
//! APP14 colour transforms, reduced-size (DC-only) decoding.

use std::fmt;

#[derive(Debug, Clone)]
pub struct JpegError(pub String);

impl fmt::Display for JpegError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for JpegError {}

fn err<T>(m: &str) -> Result<T, JpegError> {
    Err(JpegError(m.to_string()))
}

#[derive(Debug, Clone)]
pub struct JpegInfo {
    pub width: u32,
    pub height: u32,
    pub components: u8,
    pub bits: u8,
    pub progressive: bool,
    pub adobe_transform: Option<u8>,
    pub jfif: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct DecodeOptions {
    /// PDF /ColorTransform: None = automatic.
    pub color_transform: Option<bool>,
    /// 1, 2, 4 or 8 (8 = DC only).
    pub scale_denom: u8,
}

impl Default for DecodeOptions {
    fn default() -> Self {
        DecodeOptions { color_transform: None, scale_denom: 1 }
    }
}

#[derive(Debug, Clone)]
pub struct JpegImage {
    pub width: u32,
    pub height: u32,
    pub components: u8,
    pub data: Vec<u8>,
    pub truncated: bool,
}

const MAX_PIXELS: u64 = 1 << 28;

static ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21,
    28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54,
    47, 55, 62, 63,
];

// ---------------------------------------------------------------------------
// Huffman

const LOOKUP_BITS: u32 = 9;

#[derive(Clone)]
struct Huffman {
    lut: Vec<u16>, // (len << 8) | value, len 0 = slow path
    maxcode: [i32; 18],
    valptr: [i32; 17],
    mincode: [i32; 17],
    vals: Vec<u8>,
}

impl Huffman {
    fn new(counts: &[u8; 16], vals: &[u8]) -> Option<Huffman> {
        let total: usize = counts.iter().map(|&c| c as usize).sum();
        if total > 256 || total > vals.len() {
            return None;
        }
        let mut h = Huffman {
            lut: vec![0; 1 << LOOKUP_BITS],
            maxcode: [-1; 18],
            valptr: [0; 17],
            mincode: [0; 17],
            vals: vals[..total].to_vec(),
        };
        let mut code: i32 = 0;
        let mut k = 0usize;
        for len in 1..=16usize {
            let n = counts[len - 1] as usize;
            h.valptr[len] = k as i32;
            h.mincode[len] = code;
            for _ in 0..n {
                if len as u32 <= LOOKUP_BITS {
                    let shift = LOOKUP_BITS - len as u32;
                    let base = (code as usize) << shift;
                    for j in 0..(1usize << shift) {
                        if base + j < h.lut.len() {
                            h.lut[base + j] = ((len as u16) << 8) | h.vals[k] as u16;
                        }
                    }
                }
                code += 1;
                k += 1;
            }
            h.maxcode[len] = if n > 0 { code - 1 } else { -1 };
            code <<= 1;
        }
        h.maxcode[17] = i32::MAX;
        Some(h)
    }
}

// ---------------------------------------------------------------------------
// Bit reader

struct Bits<'a> {
    d: &'a [u8],
    p: usize,
    acc: u64,
    n: u32,
    marker: bool,
    /// Bytes of zero padding fed past the end of data.
    virtual_bytes: usize,
}

impl<'a> Bits<'a> {
    fn new(d: &'a [u8], p: usize) -> Self {
        Bits { d, p, acc: 0, n: 0, marker: false, virtual_bytes: 0 }
    }

    #[inline]
    fn fill(&mut self) {
        while self.n <= 56 {
            let b = if self.marker || self.p >= self.d.len() {
                self.virtual_bytes += 1;
                0u8
            } else {
                let b = self.d[self.p];
                if b == 0xFF {
                    // Skip fill bytes.
                    let mut q = self.p + 1;
                    while q < self.d.len() && self.d[q] == 0xFF {
                        q += 1;
                    }
                    match self.d.get(q) {
                        Some(0) => {
                            self.p = q + 1;
                            0xFF
                        }
                        _ => {
                            self.marker = true;
                            self.p = q - 1;
                            self.virtual_bytes += 1;
                            0
                        }
                    }
                } else {
                    self.p += 1;
                    b
                }
            };
            self.acc |= (b as u64) << (56 - self.n);
            self.n += 8;
        }
    }

    #[inline]
    fn peek(&mut self, k: u32) -> u32 {
        if self.n < k {
            self.fill();
        }
        (self.acc >> (64 - k)) as u32
    }

    #[inline]
    fn consume(&mut self, k: u32) {
        self.acc <<= k;
        self.n -= k;
    }

    #[inline]
    fn bits(&mut self, k: u32) -> u32 {
        if k == 0 {
            return 0;
        }
        let v = self.peek(k);
        self.consume(k);
        v
    }

    #[inline]
    fn bit(&mut self) -> bool {
        self.bits(1) != 0
    }

    #[inline]
    fn decode(&mut self, h: &Huffman) -> u8 {
        if self.n < 16 {
            self.fill();
        }
        let look = (self.acc >> (64 - LOOKUP_BITS)) as usize;
        let e = h.lut[look];
        if e >> 8 != 0 {
            self.consume((e >> 8) as u32);
            return e as u8;
        }
        for len in (LOOKUP_BITS + 1)..=16 {
            let code = (self.acc >> (64 - len)) as i32;
            if code <= h.maxcode[len as usize] {
                self.consume(len);
                let idx = h.valptr[len as usize] + code - h.mincode[len as usize];
                return h.vals.get(idx as usize).copied().unwrap_or(0);
            }
        }
        // Invalid code: swallow a bit to make progress.
        self.consume(1);
        0
    }

    #[inline]
    fn receive_extend(&mut self, s: u32) -> i32 {
        if s == 0 {
            return 0;
        }
        let s = s.min(16);
        let v = self.bits(s) as i32;
        if v < 1 << (s - 1) {
            v - (1 << s) + 1
        } else {
            v
        }
    }

    /// Discards buffered bits and moves past a restart marker.
    fn restart(&mut self) {
        self.acc = 0;
        self.n = 0;
        self.marker = false;
        // Find the next marker.
        let mut p = self.p;
        while p + 1 < self.d.len() {
            if self.d[p] == 0xFF && self.d[p + 1] != 0 && self.d[p + 1] != 0xFF {
                let m = self.d[p + 1];
                if (0xD0..=0xD7).contains(&m) {
                    p += 2;
                }
                break;
            }
            p += 1;
        }
        self.p = p.min(self.d.len());
    }
}

// ---------------------------------------------------------------------------
// Decoder state

#[derive(Clone)]
struct Component {
    id: u8,
    h: usize,
    v: usize,
    tq: usize,
    /// Blocks per line / column (padded to whole MCUs).
    bw: usize,
    bh: usize,
    /// Blocks actually covering the component (for non-interleaved scans).
    bw_real: usize,
    bh_real: usize,
    /// Coefficients (progressive only).
    coefs: Vec<i16>,
    /// Decoded samples, (bw*8 >> scale_shift) wide.
    plane: Vec<u8>,
    dc_pred: i32,
    dc_tbl: usize,
    ac_tbl: usize,
}

struct Decoder<'a> {
    data: &'a [u8],
    width: usize,
    height: usize,
    bits: u8,
    progressive: bool,
    comps: Vec<Component>,
    qt: [[u16; 64]; 4],
    dc: [Option<Huffman>; 4],
    ac: [Option<Huffman>; 4],
    restart_interval: usize,
    hmax: usize,
    vmax: usize,
    mcux: usize,
    mcuy: usize,
    adobe: Option<u8>,
    jfif: bool,
    eobrun: u32,
    truncated: bool,
    /// Scale shift: 0 = full size, 3 = DC only.
    shift: u32,
    /// Float dequantisation tables prescaled for the AAN IDCT.
    fq: [[f32; 64]; 4],
}

fn be16(d: &[u8], p: usize) -> usize {
    ((*d.get(p).unwrap_or(&0) as usize) << 8) | *d.get(p + 1).unwrap_or(&0) as usize
}

impl<'a> Decoder<'a> {
    fn new(data: &'a [u8]) -> Self {
        Decoder {
            data,
            width: 0,
            height: 0,
            bits: 8,
            progressive: false,
            comps: Vec::new(),
            qt: [[1; 64]; 4],
            dc: [None, None, None, None],
            ac: [None, None, None, None],
            restart_interval: 0,
            hmax: 1,
            vmax: 1,
            mcux: 0,
            mcuy: 0,
            adobe: None,
            jfif: false,
            eobrun: 0,
            truncated: false,
            shift: 0,
            fq: [[0.0; 64]; 4],
        }
    }

    fn parse_sof(&mut self, seg: &[u8], progressive: bool) -> Result<(), JpegError> {
        if seg.len() < 6 {
            return err("short SOF");
        }
        self.progressive = progressive;
        self.bits = seg[0];
        if self.bits != 8 && self.bits != 12 {
            return err("unsupported sample precision");
        }
        self.height = be16(seg, 1);
        self.width = be16(seg, 3);
        let nc = seg[5] as usize;
        if !(1..=4).contains(&nc) || seg.len() < 6 + nc * 3 {
            return err("bad component count");
        }
        if self.width == 0 {
            return err("zero width");
        }
        self.comps.clear();
        for i in 0..nc {
            let o = 6 + i * 3;
            let h = (seg[o + 1] >> 4).clamp(1, 4) as usize;
            let v = (seg[o + 1] & 15).clamp(1, 4) as usize;
            self.comps.push(Component {
                id: seg[o],
                h,
                v,
                tq: (seg[o + 2] & 3) as usize,
                bw: 0,
                bh: 0,
                bw_real: 0,
                bh_real: 0,
                coefs: Vec::new(),
                plane: Vec::new(),
                dc_pred: 0,
                dc_tbl: 0,
                ac_tbl: 0,
            });
        }
        Ok(())
    }

    /// Sets up block geometry once the height is known.
    fn setup(&mut self) -> Result<(), JpegError> {
        if self.height == 0 {
            return err("zero height");
        }
        if (self.width as u64) * (self.height as u64) > MAX_PIXELS {
            return err("image too large");
        }
        self.hmax = self.comps.iter().map(|c| c.h).max().unwrap_or(1);
        self.vmax = self.comps.iter().map(|c| c.v).max().unwrap_or(1);
        self.mcux = self.width.div_ceil(8 * self.hmax);
        self.mcuy = self.height.div_ceil(8 * self.vmax);
        let bsize = 8usize >> self.shift;
        for c in self.comps.iter_mut() {
            c.bw = self.mcux * c.h;
            c.bh = self.mcuy * c.v;
            c.bw_real = (self.width * c.h).div_ceil(self.hmax).div_ceil(8);
            c.bh_real = (self.height * c.v).div_ceil(self.vmax).div_ceil(8);
            if self.progressive {
                c.coefs = vec![0; c.bw * c.bh * 64];
            }
            c.plane = vec![if self.bits == 12 { 128 } else { 128 }; c.bw * bsize * c.bh * bsize];
        }
        Ok(())
    }

    fn prepare_fq(&mut self) {
        let aan: [f32; 8] = [1.0, 1.387039845, 1.306562965, 1.175875602, 1.0, 0.785694958, 0.541196100, 0.275899379];
        for t in 0..4 {
            for i in 0..64 {
                let (r, c) = (i / 8, i % 8);
                self.fq[t][i] = self.qt[t][i] as f32 * aan[r] * aan[c] / 8.0;
            }
        }
    }

    fn decode(&mut self) -> Result<(), JpegError> {
        let d = self.data;
        let mut p = 0usize;
        // Find SOI (tolerate junk before it).
        while p + 1 < d.len() && !(d[p] == 0xFF && d[p + 1] == 0xD8) {
            p += 1;
        }
        if p + 1 >= d.len() {
            return err("no SOI marker");
        }
        p += 2;
        let mut frame_ready = false;
        let mut any_scan = false;
        loop {
            // Next marker.
            while p < d.len() && d[p] != 0xFF {
                p += 1;
            }
            while p < d.len() && d[p] == 0xFF {
                p += 1;
            }
            if p >= d.len() {
                if !any_scan {
                    return err("no image data");
                }
                self.truncated = true;
                break;
            }
            let m = d[p];
            p += 1;
            match m {
                0xD8 | 0x01 | 0xD0..=0xD7 => continue,
                0xD9 => break,
                _ => {}
            }
            let len = be16(d, p);
            if len < 2 {
                return err("bad segment length");
            }
            let seg_end = (p + len).min(d.len());
            let seg = &d[(p + 2).min(seg_end)..seg_end];
            match m {
                0xC0 | 0xC1 | 0xC2 => {
                    self.parse_sof(seg, m == 0xC2)?;
                    if self.height > 0 {
                        self.setup()?;
                        frame_ready = true;
                    }
                }
                0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return err("unsupported JPEG process"),
                0xC4 => self.parse_dht(seg)?,
                0xDB => self.parse_dqt(seg)?,
                0xDD => self.restart_interval = be16(seg, 0),
                0xDC => {
                    // DNL: height defined now.
                    if self.height == 0 {
                        self.height = be16(seg, 0);
                        self.setup()?;
                        frame_ready = true;
                    }
                }
                0xEE => {
                    if seg.len() >= 12 && &seg[..5] == b"Adobe" {
                        self.adobe = Some(seg[11]);
                    }
                }
                0xE0 => {
                    if seg.len() >= 4 && &seg[..4] == b"JFIF" {
                        self.jfif = true;
                    }
                }
                0xDA => {
                    if !frame_ready {
                        if self.height == 0 && !self.comps.is_empty() {
                            // Height via DNL later; we can't decode without it. Guess from data size.
                            return err("height defined by DNL is unsupported");
                        }
                        return err("scan before frame header");
                    }
                    self.prepare_fq();
                    let end = self.decode_scan(seg, seg_end);
                    any_scan = true;
                    p = end;
                    continue;
                }
                _ => {}
            }
            p = seg_end;
        }
        if !frame_ready {
            return err("no frame");
        }
        if self.progressive {
            self.idct_all();
        }
        Ok(())
    }

    fn parse_dht(&mut self, seg: &[u8]) -> Result<(), JpegError> {
        let mut p = 0usize;
        while p + 17 <= seg.len() {
            let tc = seg[p] >> 4;
            let th = (seg[p] & 3) as usize;
            let mut counts = [0u8; 16];
            counts.copy_from_slice(&seg[p + 1..p + 17]);
            let total: usize = counts.iter().map(|&c| c as usize).sum();
            p += 17;
            let vals = &seg[p..(p + total).min(seg.len())];
            p += total;
            let h = Huffman::new(&counts, vals).ok_or_else(|| JpegError("bad Huffman table".into()))?;
            if tc == 0 {
                self.dc[th] = Some(h);
            } else {
                self.ac[th] = Some(h);
            }
        }
        Ok(())
    }

    fn parse_dqt(&mut self, seg: &[u8]) -> Result<(), JpegError> {
        let mut p = 0usize;
        while p < seg.len() {
            let pq = seg[p] >> 4;
            let tq = (seg[p] & 3) as usize;
            p += 1;
            for k in 0..64 {
                let v = if pq == 0 {
                    let v = *seg.get(p).unwrap_or(&1) as u16;
                    p += 1;
                    v
                } else {
                    let v = be16(seg, p) as u16;
                    p += 2;
                    v
                };
                self.qt[tq][ZIGZAG[k]] = v.max(1);
            }
        }
        Ok(())
    }

    /// Decodes one scan; returns the file position after its entropy data.
    fn decode_scan(&mut self, seg: &[u8], data_start: usize) -> usize {
        let ns = *seg.first().unwrap_or(&0) as usize;
        let mut sc: Vec<usize> = Vec::with_capacity(ns);
        for i in 0..ns {
            let cid = *seg.get(1 + i * 2).unwrap_or(&0);
            let tbl = *seg.get(2 + i * 2).unwrap_or(&0);
            if let Some(ci) = self.comps.iter().position(|c| c.id == cid) {
                self.comps[ci].dc_tbl = (tbl >> 4) as usize & 3;
                self.comps[ci].ac_tbl = (tbl & 15) as usize & 3;
                sc.push(ci);
            }
        }
        let o = 1 + ns * 2;
        let ss = *seg.get(o).unwrap_or(&0) as usize;
        let se = (*seg.get(o + 1).unwrap_or(&63) as usize).min(63);
        let ah = (*seg.get(o + 2).unwrap_or(&0) >> 4) as u32;
        let al = (*seg.get(o + 2).unwrap_or(&0) & 15) as u32;
        let mut bits = Bits::new(self.data, data_start);
        for c in self.comps.iter_mut() {
            c.dc_pred = 0;
        }
        self.eobrun = 0;
        if sc.is_empty() {
            return data_start;
        }
        let single = sc.len() == 1;
        let (units_x, units_y) = if single {
            let c = &self.comps[sc[0]];
            (c.bw_real, c.bh_real)
        } else {
            (self.mcux, self.mcuy)
        };
        let total = units_x * units_y;
        let mut todo_restart = self.restart_interval;
        let mut block = [0i32; 64];
        for unit in 0..total {
            if self.restart_interval > 0 && unit > 0 && todo_restart == 0 {
                bits.restart();
                for c in self.comps.iter_mut() {
                    c.dc_pred = 0;
                }
                self.eobrun = 0;
                todo_restart = self.restart_interval;
            }
            if self.restart_interval > 0 {
                todo_restart -= 1;
            }
            let (ux, uy) = (unit % units_x, unit / units_x);
            for &ci in &sc {
                let (h, v) = if single { (1, 1) } else { (self.comps[ci].h, self.comps[ci].v) };
                for by in 0..v {
                    for bx in 0..h {
                        let (bxx, byy) = if single { (ux, uy) } else { (ux * h + bx, uy * v + by) };
                        if self.progressive {
                            self.decode_prog_block(&mut bits, ci, bxx, byy, ss, se, ah, al);
                        } else {
                            self.decode_base_block(&mut bits, ci, &mut block);
                            self.store_block(ci, bxx, byy, &block);
                        }
                    }
                }
            }
            if bits.virtual_bytes > 64 && bits.p >= self.data.len() {
                self.truncated = true;
                break;
            }
        }
        // Position after the entropy-coded data: next marker that isn't RSTn.
        let d = self.data;
        let mut p = bits.p.max(data_start);
        while p + 1 < d.len() {
            if d[p] == 0xFF && d[p + 1] != 0 && !(0xD0..=0xD7).contains(&d[p + 1]) && d[p + 1] != 0xFF {
                break;
            }
            p += 1;
        }
        p
    }

    #[inline]
    fn decode_base_block(&mut self, bits: &mut Bits<'_>, ci: usize, block: &mut [i32; 64]) {
        *block = [0; 64];
        let c = &self.comps[ci];
        let (Some(dc), Some(ac)) = (self.dc[c.dc_tbl].as_ref(), self.ac[c.ac_tbl].as_ref()) else {
            return;
        };
        let s = bits.decode(dc) as u32;
        let diff = bits.receive_extend(s);
        let pred = c.dc_pred.wrapping_add(diff);
        self.comps[ci].dc_pred = pred;
        block[0] = pred;
        if self.shift == 3 {
            // DC only: still need to skip AC coefficients.
            let mut k = 1;
            while k < 64 {
                let rs = bits.decode(ac);
                let r = (rs >> 4) as usize;
                let s = (rs & 15) as u32;
                if s == 0 {
                    if r != 15 {
                        break;
                    }
                    k += 16;
                } else {
                    k += r;
                    bits.consume_bits(s);
                    k += 1;
                }
            }
            return;
        }
        let mut k = 1;
        while k < 64 {
            let rs = bits.decode(ac);
            let r = (rs >> 4) as usize;
            let s = (rs & 15) as u32;
            if s == 0 {
                if r != 15 {
                    break;
                }
                k += 16;
                continue;
            }
            k += r;
            if k > 63 {
                break;
            }
            block[ZIGZAG[k]] = bits.receive_extend(s);
            k += 1;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn decode_prog_block(&mut self, bits: &mut Bits<'_>, ci: usize, bx: usize, by: usize, ss: usize, se: usize, ah: u32, al: u32) {
        let bw = self.comps[ci].bw;
        let bh = self.comps[ci].bh;
        if bx >= bw || by >= bh {
            return;
        }
        let base = (by * bw + bx) * 64;
        if ss == 0 {
            // DC scan.
            if ah == 0 {
                let Some(dc) = self.dc[self.comps[ci].dc_tbl].as_ref() else { return };
                let s = bits.decode(dc) as u32;
                let diff = bits.receive_extend(s);
                let c = &mut self.comps[ci];
                c.dc_pred = c.dc_pred.wrapping_add(diff);
                c.coefs[base] = (c.dc_pred << al) as i16;
            } else if bits.bit() {
                self.comps[ci].coefs[base] |= (1 << al) as i16;
            }
            return;
        }
        let Some(ac) = self.ac[self.comps[ci].ac_tbl].as_ref() else { return };
        let coefs = &mut self.comps[ci].coefs[base..base + 64];
        if ah == 0 {
            if self.eobrun > 0 {
                self.eobrun -= 1;
                return;
            }
            let mut k = ss;
            while k <= se {
                let rs = bits.decode(ac);
                let r = (rs >> 4) as u32;
                let s = (rs & 15) as u32;
                if s == 0 {
                    if r < 15 {
                        self.eobrun = (1 << r) - 1;
                        if r > 0 {
                            self.eobrun += bits.bits(r);
                        }
                        break;
                    }
                    k += 16;
                } else {
                    k += r as usize;
                    if k > 63 {
                        break;
                    }
                    coefs[ZIGZAG[k]] = (bits.receive_extend(s) * (1 << al)) as i16;
                    k += 1;
                }
            }
            return;
        }
        // AC refinement.
        let p1: i16 = 1 << al;
        let m1: i16 = (-1i32 << al) as i16;
        let mut k = ss;
        if self.eobrun == 0 {
            while k <= se {
                let rs = bits.decode(ac);
                let mut r = (rs >> 4) as i32;
                let s = (rs & 15) as u32;
                let mut val: i16 = 0;
                if s != 0 {
                    val = if bits.bit() { p1 } else { m1 };
                } else if r != 15 {
                    self.eobrun = 1 << r;
                    if r > 0 {
                        self.eobrun += bits.bits(r as u32);
                    }
                    break;
                }
                while k <= se {
                    let z = ZIGZAG[k];
                    if coefs[z] != 0 {
                        if bits.bit() && (coefs[z] & p1) == 0 {
                            coefs[z] = if coefs[z] >= 0 { coefs[z].wrapping_add(p1) } else { coefs[z].wrapping_add(m1) };
                        }
                    } else {
                        if r == 0 {
                            break;
                        }
                        r -= 1;
                    }
                    k += 1;
                }
                if val != 0 && k <= se {
                    coefs[ZIGZAG[k]] = val;
                }
                k += 1;
            }
        }
        if self.eobrun > 0 {
            while k <= se {
                let z = ZIGZAG[k];
                if coefs[z] != 0 && bits.bit() && (coefs[z] & p1) == 0 {
                    coefs[z] = if coefs[z] >= 0 { coefs[z].wrapping_add(p1) } else { coefs[z].wrapping_add(m1) };
                }
                k += 1;
            }
            self.eobrun -= 1;
        }
    }

    fn idct_all(&mut self) {
        let mut block = [0i32; 64];
        for ci in 0..self.comps.len() {
            let (bw, bh) = (self.comps[ci].bw, self.comps[ci].bh);
            for by in 0..bh {
                for bx in 0..bw {
                    let base = (by * bw + bx) * 64;
                    for i in 0..64 {
                        block[i] = self.comps[ci].coefs[base + i] as i32;
                    }
                    self.store_block(ci, bx, by, &block);
                }
            }
            self.comps[ci].coefs = Vec::new();
        }
    }

    /// Dequantises, transforms and writes a block into the component plane.
    fn store_block(&mut self, ci: usize, bx: usize, by: usize, block: &[i32; 64]) {
        let c = &self.comps[ci];
        if bx >= c.bw || by >= c.bh {
            return;
        }
        let q = &self.fq[c.tq];
        let bsize = 8usize >> self.shift;
        let stride = c.bw * bsize;
        let (level, maxv, out_shift) = if self.bits == 12 { (2048.0f32, 4095.0f32, 4) } else { (128.0, 255.0, 0) };
        let off = by * bsize * stride + bx * bsize;
        if self.shift == 3 {
            let v = (block[0] as f32 * self.qt[c.tq][0] as f32 / 8.0 + level).clamp(0.0, maxv) as u32;
            self.comps[ci].plane[off] = (v >> out_shift) as u8;
            return;
        }
        let mut ws = [0f32; 64];
        idct_aan(block, q, &mut ws);
        let plane = &mut self.comps[ci].plane;
        for y in 0..8 {
            let row = &mut plane[off + y * stride..off + y * stride + 8];
            for x in 0..8 {
                let v = (ws[y * 8 + x] + level + 0.5).clamp(0.0, maxv) as u32;
                row[x] = (v >> out_shift) as u8;
            }
        }
    }
}

impl Bits<'_> {
    #[inline]
    fn consume_bits(&mut self, s: u32) {
        let _ = self.bits(s.min(16));
    }
}

/// Float AAN inverse DCT with prescaled dequantisation (`q` includes 1/8).
fn idct_aan(input: &[i32; 64], q: &[f32; 64], out: &mut [f32; 64]) {
    let mut ws = [0f32; 64];
    // Columns.
    for c in 0..8 {
        let ac_zero = (1..8).all(|r| input[r * 8 + c] == 0);
        if ac_zero {
            let dc = input[c] as f32 * q[c];
            for r in 0..8 {
                ws[r * 8 + c] = dc;
            }
            continue;
        }
        let i = |r: usize| input[r * 8 + c] as f32 * q[r * 8 + c];
        let tmp0 = i(0);
        let tmp1 = i(2);
        let tmp2 = i(4);
        let tmp3 = i(6);
        let tmp10 = tmp0 + tmp2;
        let tmp11 = tmp0 - tmp2;
        let tmp13 = tmp1 + tmp3;
        let tmp12 = (tmp1 - tmp3) * 1.414213562 - tmp13;
        let e0 = tmp10 + tmp13;
        let e3 = tmp10 - tmp13;
        let e1 = tmp11 + tmp12;
        let e2 = tmp11 - tmp12;
        let tmp4 = i(1);
        let tmp5 = i(3);
        let tmp6 = i(5);
        let tmp7 = i(7);
        let z13 = tmp6 + tmp5;
        let z10 = tmp6 - tmp5;
        let z11 = tmp4 + tmp7;
        let z12 = tmp4 - tmp7;
        let o7 = z11 + z13;
        let o11 = (z11 - z13) * 1.414213562;
        let z5 = (z10 + z12) * 1.847759065;
        let o10 = 1.082392200 * z12 - z5;
        let o12 = -2.613125930 * z10 + z5;
        let o6 = o12 - o7;
        let o5 = o11 - o6;
        let o4 = o10 + o5;
        ws[c] = e0 + o7;
        ws[7 * 8 + c] = e0 - o7;
        ws[8 + c] = e1 + o6;
        ws[6 * 8 + c] = e1 - o6;
        ws[2 * 8 + c] = e2 + o5;
        ws[5 * 8 + c] = e2 - o5;
        ws[4 * 8 + c] = e3 + o4;
        ws[3 * 8 + c] = e3 - o4;
    }
    // Rows.
    for r in 0..8 {
        let w = &ws[r * 8..r * 8 + 8];
        let tmp10 = w[0] + w[4];
        let tmp11 = w[0] - w[4];
        let tmp13 = w[2] + w[6];
        let tmp12 = (w[2] - w[6]) * 1.414213562 - tmp13;
        let e0 = tmp10 + tmp13;
        let e3 = tmp10 - tmp13;
        let e1 = tmp11 + tmp12;
        let e2 = tmp11 - tmp12;
        let z13 = w[5] + w[3];
        let z10 = w[5] - w[3];
        let z11 = w[1] + w[7];
        let z12 = w[1] - w[7];
        let o7 = z11 + z13;
        let o11 = (z11 - z13) * 1.414213562;
        let z5 = (z10 + z12) * 1.847759065;
        let o10 = 1.082392200 * z12 - z5;
        let o12 = -2.613125930 * z10 + z5;
        let o6 = o12 - o7;
        let o5 = o11 - o6;
        let o4 = o10 + o5;
        let o = &mut out[r * 8..r * 8 + 8];
        o[0] = e0 + o7;
        o[7] = e0 - o7;
        o[1] = e1 + o6;
        o[6] = e1 - o6;
        o[2] = e2 + o5;
        o[5] = e2 - o5;
        o[4] = e3 + o4;
        o[3] = e3 - o4;
    }
}

// ---------------------------------------------------------------------------
// Output assembly

#[inline]
fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

struct YccTables {
    cr_r: [i32; 256],
    cb_b: [i32; 256],
    cr_g: [i32; 256],
    cb_g: [i32; 256],
}

fn ycc_tables() -> &'static YccTables {
    use std::sync::OnceLock;
    static T: OnceLock<YccTables> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = YccTables { cr_r: [0; 256], cb_b: [0; 256], cr_g: [0; 256], cb_g: [0; 256] };
        for i in 0..256 {
            let x = i as f64 - 128.0;
            t.cr_r[i] = (1.402 * x).round() as i32;
            t.cb_b[i] = (1.772 * x).round() as i32;
            t.cr_g[i] = (-0.714136 * x * 65536.0).round() as i32;
            t.cb_g[i] = (-0.344136 * x * 65536.0 + 32768.0).round() as i32;
        }
        t
    })
}

/// Per-output-coordinate source index pair and weight (0..256) for
/// upsampling a component with factor `num/den`.
fn upsample_map(out_len: usize, src_len: usize, f: usize, fmax: usize) -> Vec<(u32, u32, u16)> {
    let mut v = Vec::with_capacity(out_len);
    for x in 0..out_len {
        if f == fmax {
            let i = x.min(src_len.saturating_sub(1)) as u32;
            v.push((i, i, 0));
            continue;
        }
        let pos = (x as f32 + 0.5) * f as f32 / fmax as f32 - 0.5;
        let p = pos.max(0.0);
        let i0 = (p.floor() as usize).min(src_len.saturating_sub(1));
        let i1 = (i0 + 1).min(src_len.saturating_sub(1));
        let w = ((p - i0 as f32) * 256.0) as u16;
        v.push((i0 as u32, i1 as u32, w.min(256)));
    }
    v
}

impl Decoder<'_> {
    fn output(&self, opts: &DecodeOptions) -> JpegImage {
        let shift = self.shift;
        let ow = self.width.div_ceil(1 << shift);
        let oh = self.height.div_ceil(1 << shift);
        let nc = self.comps.len();
        let bsize = 8usize >> shift;
        // Colour transform decision.
        let transform = match opts.color_transform {
            Some(t) => t && (nc == 3 || nc == 4),
            None => match self.adobe {
                Some(t) => t != 0 && (nc == 3 || nc == 4),
                None => {
                    if nc == 3 {
                        // RGB component ids mean no transform.
                        !(self.comps[0].id == b'R' && self.comps[1].id == b'G' && self.comps[2].id == b'B')
                    } else {
                        false
                    }
                }
            },
        };
        let out_c = if nc == 2 { 1 } else { nc };
        let mut out = vec![0u8; ow * oh * out_c];
        let maps_x: Vec<Vec<(u32, u32, u16)>> =
            self.comps.iter().map(|c| upsample_map(ow, c.bw * bsize, c.h, self.hmax)).collect();
        let maps_y: Vec<Vec<(u32, u32, u16)>> =
            self.comps.iter().map(|c| upsample_map(oh, c.bh * bsize, c.v, self.vmax)).collect();
        let mut rows: Vec<Vec<u8>> = vec![vec![0u8; ow]; nc];
        let t = ycc_tables();
        for y in 0..oh {
            for (ci, c) in self.comps.iter().enumerate().take(nc) {
                let stride = c.bw * bsize;
                let (y0, y1, wy) = maps_y[ci][y];
                let r0 = &c.plane[y0 as usize * stride..(y0 as usize + 1) * stride];
                let r1 = &c.plane[y1 as usize * stride..(y1 as usize + 1) * stride];
                let row = &mut rows[ci];
                let mx = &maps_x[ci];
                if c.h == self.hmax && wy == 0 {
                    row.copy_from_slice(&r0[..ow]);
                } else {
                    let wy = wy as u32;
                    for x in 0..ow {
                        let (x0, x1, wx) = mx[x];
                        let wx = wx as u32;
                        let a = r0[x0 as usize] as u32 * (256 - wx) + r0[x1 as usize] as u32 * wx;
                        let b = r1[x0 as usize] as u32 * (256 - wx) + r1[x1 as usize] as u32 * wx;
                        row[x] = ((a * (256 - wy) + b * wy + 32768) >> 16) as u8;
                    }
                }
            }
            let o = &mut out[y * ow * out_c..(y + 1) * ow * out_c];
            match (nc, transform) {
                (1, _) | (2, _) => o.copy_from_slice(&rows[0][..ow]),
                (3, true) | (4, true) => {
                    for x in 0..ow {
                        let yy = rows[0][x] as i32;
                        let cb = rows[1][x] as usize;
                        let cr = rows[2][x] as usize;
                        let r = clamp_u8(yy + t.cr_r[cr]);
                        let g = clamp_u8(yy + ((t.cb_g[cb] + t.cr_g[cr]) >> 16));
                        let b = clamp_u8(yy + t.cb_b[cb]);
                        if nc == 3 {
                            o[x * 3] = r;
                            o[x * 3 + 1] = g;
                            o[x * 3 + 2] = b;
                        } else {
                            o[x * 4] = 255 - r;
                            o[x * 4 + 1] = 255 - g;
                            o[x * 4 + 2] = 255 - b;
                            o[x * 4 + 3] = rows[3][x];
                        }
                    }
                }
                _ => {
                    for x in 0..ow {
                        for ci in 0..nc {
                            o[x * nc + ci] = rows[ci][x];
                        }
                    }
                }
            }
        }
        JpegImage { width: ow as u32, height: oh as u32, components: out_c as u8, data: out, truncated: self.truncated }
    }
}

/// Reads the frame header without decoding.
pub fn read_info(data: &[u8]) -> Result<JpegInfo, JpegError> {
    let mut p = 0usize;
    while p + 1 < data.len() && !(data[p] == 0xFF && data[p + 1] == 0xD8) {
        p += 1;
    }
    p += 2;
    let mut adobe = None;
    let mut jfif = false;
    while p + 3 < data.len() {
        if data[p] != 0xFF {
            p += 1;
            continue;
        }
        let m = data[p + 1];
        if m == 0xFF {
            p += 1;
            continue;
        }
        p += 2;
        if m == 0xD8 || m == 0x01 || (0xD0..=0xD7).contains(&m) {
            continue;
        }
        if m == 0xD9 {
            break;
        }
        let len = be16(data, p);
        let seg = &data[(p + 2).min(data.len())..(p + len).min(data.len())];
        match m {
            0xEE if seg.len() >= 12 && &seg[..5] == b"Adobe" => adobe = Some(seg[11]),
            0xE0 if seg.len() >= 4 && &seg[..4] == b"JFIF" => jfif = true,
            0xC0..=0xCF if m != 0xC4 && m != 0xC8 && m != 0xCC => {
                if seg.len() < 6 {
                    return err("short SOF");
                }
                return Ok(JpegInfo {
                    width: be16(seg, 3) as u32,
                    height: be16(seg, 1) as u32,
                    components: seg[5],
                    bits: seg[0],
                    progressive: matches!(m, 0xC2 | 0xC6 | 0xCA | 0xCE),
                    adobe_transform: adobe,
                    jfif,
                });
            }
            _ => {}
        }
        if len < 2 {
            break;
        }
        p += len;
    }
    err("no frame header")
}

pub fn decode(data: &[u8], opts: &DecodeOptions) -> Result<JpegImage, JpegError> {
    let mut d = Decoder::new(data);
    d.shift = match opts.scale_denom {
        8 => 3,
        _ => 0,
    };
    d.decode()?;
    let mut img = d.output(opts);
    if opts.scale_denom == 2 || opts.scale_denom == 4 {
        img = box_downscale(&img, opts.scale_denom as usize);
    }
    Ok(img)
}

fn box_downscale(img: &JpegImage, f: usize) -> JpegImage {
    let (w, h, n) = (img.width as usize, img.height as usize, img.components as usize);
    let ow = w.div_ceil(f);
    let oh = h.div_ceil(f);
    let mut out = vec![0u8; ow * oh * n];
    for oy in 0..oh {
        for ox in 0..ow {
            for c in 0..n {
                let mut sum = 0u32;
                let mut cnt = 0u32;
                for y in oy * f..((oy + 1) * f).min(h) {
                    for x in ox * f..((ox + 1) * f).min(w) {
                        sum += img.data[(y * w + x) * n + c] as u32;
                        cnt += 1;
                    }
                }
                out[(oy * ow + ox) * n + c] = ((sum + cnt / 2) / cnt.max(1)) as u8;
            }
        }
    }
    JpegImage { width: ow as u32, height: oh as u32, components: img.components, data: out, truncated: img.truncated }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idct_dc_only() {
        let mut b = [0i32; 64];
        b[0] = 80;
        let mut q = [0f32; 64];
        q[0] = 1.0 / 8.0;
        let mut out = [0f32; 64];
        idct_aan(&b, &q, &mut out);
        for v in out {
            assert!((v - 10.0).abs() < 1e-4);
        }
    }

    #[test]
    fn garbage_does_not_panic() {
        let mut seed = 1u64;
        for len in [0usize, 1, 2, 10, 100, 1000] {
            let mut d = vec![0u8; len];
            for b in d.iter_mut() {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                *b = (seed >> 56) as u8;
            }
            if len > 2 {
                d[0] = 0xFF;
                d[1] = 0xD8;
            }
            let _ = decode(&d, &DecodeOptions::default());
        }
    }
}
