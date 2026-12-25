//! JPEG: the encoder, and the decoder (ITU-T T.81): baseline, extended (8/12-bit) and progressive
//! Huffman coding, restart intervals, arbitrary sampling factors, Adobe
//! APP14 colour transforms, reduced-size (DC-only) decoding.

pub mod encode;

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
    /// The height, for files that say the greatest there is: that stands
    /// for one that was not known when they were begun.
    pub height: Option<u16>,
}

impl Default for DecodeOptions {
    fn default() -> Self {
        DecodeOptions { color_transform: None, scale_denom: 1, height: None }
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
    /// AC codes whose magnitude bits fit the lookup too:
    /// (coefficient << 16) | (run << 8) | total length; 0 = none.
    fast: Vec<i32>,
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
            fast: vec![0; 1 << LOOKUP_BITS],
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
        for i in 0..h.lut.len() {
            let e = h.lut[i];
            let (len, rs) = ((e >> 8) as u32, (e & 0xFF) as u32);
            let (run, s) = (rs >> 4, rs & 15);
            if len == 0 || s == 0 || len + s > LOOKUP_BITS {
                continue;
            }
            let mut v = ((i as u32 >> (LOOKUP_BITS - len - s)) & ((1 << s) - 1)) as i32;
            if v < 1 << (s - 1) {
                v += 1 - (1 << s);
            }
            h.fast[i] = (v << 16) | ((run as i32) << 8) | (len + s) as i32;
        }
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
        // Eight bytes at once when none of them is 0xFF.
        if !self.marker && self.p + 8 <= self.d.len() && self.n <= 56 {
            let w = u64::from_be_bytes(self.d[self.p..self.p + 8].try_into().unwrap());
            let inv = !w;
            if inv.wrapping_sub(0x0101_0101_0101_0101) & !inv & 0x8080_8080_8080_8080 == 0 {
                let bits = (64 - self.n) / 8 * 8;
                let chunk = if bits == 64 { w } else { w >> (64 - bits) };
                self.acc |= chunk << (64 - self.n - bits);
                self.p += bits as usize / 8;
                self.n += bits;
                return;
            }
        }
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
    /// Decoded samples, (bw*8 >> shift) wide.
    plane: Vec<u8>,
    /// Scale shift of its own: less than that of the image where it has
    /// fewer samples than others.
    shift: u32,
    /// Block rows of `plane` written so far (with lazily filled planes).
    filled: usize,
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
    /// Planes start zeroed, written block row by block row (pipelined
    /// baseline, or progressive); rows never decoded get mid-grey at the end.
    lazy: bool,
    /// The height that stands for the greatest one.
    known: Option<u16>,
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
            lazy: false,
            known: None,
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
        self.height = match (be16(seg, 1), self.known) {
            (0xFFFF, Some(h)) if h > 0 => h as usize,
            (h, _) => h,
        };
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
                shift: 0,
                filled: 0,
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
        self.lazy = self.progressive || (self.shift < 3 && super::threads() > 1);
        for c in self.comps.iter_mut() {
            c.shift = self.shift;
            while matches!(c.shift, 1 | 2) && self.hmax % (c.h << (self.shift - c.shift + 1)) == 0 && self.vmax % (c.v << (self.shift - c.shift + 1)) == 0 {
                c.shift -= 1;
            }
            let bsize = 8usize >> c.shift;
            c.bw = self.mcux * c.h;
            c.bh = self.mcuy * c.v;
            c.bw_real = (self.width * c.h).div_ceil(self.hmax).div_ceil(8);
            c.bh_real = (self.height * c.v).div_ceil(self.vmax).div_ceil(8);
            if self.progressive {
                c.coefs = vec![0; c.bw * c.bh * 64];
            }
            c.plane = vec![if self.lazy { 0 } else { 128 }; c.bw * bsize * c.bh * bsize];
            c.filled = 0;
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
            for c in self.comps.iter_mut() {
                c.filled = c.bh;
            }
        }
        if self.lazy {
            for c in self.comps.iter_mut() {
                let bsize = 8usize >> c.shift;
                let start = (c.filled * bsize * c.bw * bsize).min(c.plane.len());
                c.plane[start..].fill(128);
            }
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
        // Baseline scans run as a pipeline: this thread Huffman-decodes a
        // row of units into a coefficient buffer, worker threads transform
        // finished rows into the planes (taken out of the components
        // meanwhile, one disjoint band of rows per job).
        let workers = if self.lazy && !self.progressive { (super::threads() - 1).clamp(1, 4) } else { 0 };
        let twelve = self.bits == 12;
        // Per scan component: blocks per row, block rows per unit row,
        // dequantisation tables, scale.
        let geo: Vec<(usize, usize, [f32; 64], u16, u32)> = sc
            .iter()
            .map(|&ci| {
                let c = &self.comps[ci];
                (c.bw, if single { 1 } else { c.v }, self.fq[c.tq], self.qt[c.tq][0], c.shift)
            })
            .collect();
        let offs: Vec<usize> = geo.iter().scan(0, |o, g| Some(std::mem::replace(o, *o + g.0 * g.1 * 64))).collect();
        let row_len: usize = geo.iter().map(|g| g.0 * g.1 * 64).sum();
        let mut planes: Vec<Vec<u8>> = if workers > 0 { sc.iter().map(|&ci| std::mem::take(&mut self.comps[ci].plane)).collect() } else { Vec::new() };
        type Job<'p> = (Vec<i16>, Vec<&'p mut [u8]>);
        let (job_tx, job_rx) = std::sync::mpsc::channel::<Job<'_>>();
        let (ret_tx, ret_rx) = std::sync::mpsc::channel::<Vec<i16>>();
        let job_rx = std::sync::Mutex::new(job_rx);
        let rows_done = std::thread::scope(|s| {
            for _ in 0..workers {
                let (ret_tx, job_rx, geo) = (ret_tx.clone(), &job_rx, &geo);
                s.spawn(move || {
                    loop {
                        let job = job_rx.lock().map(|r| r.recv());
                        let Ok(Ok((mut buf, rows))) = job else { break };
                        let mut off = 0;
                        for ((bw, vb, q, q0, shift), rows) in geo.iter().zip(rows) {
                            let bsize = 8usize >> shift;
                            let stride = bw * bsize;
                            for by in 0..*vb {
                                for bx in 0..*bw {
                                    // Taken out, the buffer goes back zeroed.
                                    let Some(block) = buf[off + (by * bw + bx) * 64..].first_chunk_mut() else { continue };
                                    if (by + 1) * bsize * stride <= rows.len() {
                                        write_block(rows, by * bsize * stride + bx * bsize, stride, block, q, *q0, *shift, twelve);
                                    }
                                    *block = [0; 64];
                                }
                            }
                            off += bw * vb * 64;
                        }
                        let _ = ret_tx.send(buf);
                    }
                });
            }
            let mut bands: Vec<_> = planes.iter_mut().zip(&geo).map(|(p, g)| p.chunks_mut((g.0 * g.1 * 64 >> (2 * g.4)).max(1))).collect();
            let mut cur: Vec<i16> = if workers > 0 { vec![0; row_len] } else { Vec::new() };
            let mut cur_row = 0;
            let mut flush = |cur: &mut Vec<i16>| {
                let rows: Vec<&mut [u8]> = bands.iter_mut().map(|b| b.next().unwrap_or_default()).collect();
                let next = ret_rx.try_recv().unwrap_or_else(|_| vec![0; row_len]);
                let _ = job_tx.send((std::mem::replace(cur, next), rows));
            };
            let mut todo_restart = self.restart_interval;
            let mut b16: [i16; 64];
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
                if workers > 0 {
                    while cur_row < uy {
                        flush(&mut cur);
                        cur_row += 1;
                    }
                }
                for (k, &ci) in sc.iter().enumerate() {
                    let (h, v) = if single { (1, 1) } else { (self.comps[ci].h, self.comps[ci].v) };
                    for by in 0..v {
                        for bx in 0..h {
                            let (bxx, byy) = if single { (ux, uy) } else { (ux * h + bx, uy * v + by) };
                            if self.progressive {
                                self.decode_prog_block(&mut bits, ci, bxx, byy, ss, se, ah, al);
                            } else {
                                let bw = geo[k].0;
                                if workers > 0 && bxx < bw {
                                    let base = offs[k] + ((byy - uy * geo[k].1) * bw + bxx) * 64;
                                    self.decode_base_block(&mut bits, ci, &mut cur[base..base + 64]);
                                } else {
                                    b16 = [0; 64];
                                    self.decode_base_block(&mut bits, ci, &mut b16);
                                    if workers == 0 {
                                        self.store_block(ci, bxx, byy, &b16);
                                    }
                                }
                            }
                        }
                    }
                }
                if bits.virtual_bytes > 64 && bits.p >= self.data.len() {
                    self.truncated = true;
                    break;
                }
            }
            if workers > 0 {
                flush(&mut cur);
            }
            drop(job_tx);
            cur_row + 1
        });
        drop(job_rx);
        for (k, plane) in planes.into_iter().enumerate() {
            let c = &mut self.comps[sc[k]];
            c.plane = plane;
            c.filled = c.filled.max(rows_done * geo[k].1).min(c.bh);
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
    /// Decodes one baseline block into `block` (64 entries, zeroed).
    fn decode_base_block(&mut self, bits: &mut Bits<'_>, ci: usize, block: &mut [i16]) {
        let c = &self.comps[ci];
        let (Some(dc), Some(ac)) = (self.dc[c.dc_tbl].as_ref(), self.ac[c.ac_tbl].as_ref()) else {
            return;
        };
        let s = bits.decode(dc) as u32;
        let diff = bits.receive_extend(s);
        let pred = c.dc_pred.wrapping_add(diff);
        self.comps[ci].dc_pred = pred;
        block[0] = pred.clamp(-32768, 32767) as i16;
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
            if bits.n < 16 {
                bits.fill();
            }
            let fa = ac.fast[(bits.acc >> (64 - LOOKUP_BITS)) as usize];
            if fa != 0 {
                bits.consume((fa & 0xFF) as u32);
                k += ((fa >> 8) & 0xFF) as usize;
                if k > 63 {
                    break;
                }
                block[ZIGZAG[k]] = (fa >> 16) as i16;
                k += 1;
                continue;
            }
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
            block[ZIGZAG[k]] = bits.receive_extend(s).clamp(-32768, 32767) as i16;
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
        let all: Vec<usize> = (0..self.comps.len()).collect();
        self.idct_comps(&all);
    }

    /// Transforms the stored coefficients of components `list` into their
    /// planes, block rows in parallel, and drops the coefficients.
    fn idct_comps(&mut self, list: &[usize]) {
        let twelve = self.bits == 12;
        for &ci in list {
            let shift = self.comps[ci].shift;
            let bsize = 8usize >> shift;
            let coefs = std::mem::take(&mut self.comps[ci].coefs);
            let mut plane = std::mem::take(&mut self.comps[ci].plane);
            let c = &self.comps[ci];
            let (bw, tq) = (c.bw, c.tq);
            let stride = bw * bsize;
            let (q, q0) = (&self.fq[tq], self.qt[tq][0]);
            if !coefs.is_empty() && stride > 0 {
                super::par_bands(&mut plane, stride * bsize, 8, |by0, band| {
                    for (dy, rows) in band.chunks_mut(stride * bsize).enumerate() {
                        let base = (by0 + dy) * bw * 64;
                        for bx in 0..bw {
                            let Some(block) = coefs.get(base + bx * 64..).and_then(|c| c.first_chunk()) else { return };
                            write_block(rows, bx * bsize, stride, block, q, q0, shift, twelve);
                        }
                    }
                });
            }
            self.comps[ci].plane = plane;
        }
    }

    /// Dequantises, transforms and writes a block into the component plane.
    fn store_block(&mut self, ci: usize, bx: usize, by: usize, block: &[i16; 64]) {
        let c = &self.comps[ci];
        if bx >= c.bw || by >= c.bh {
            return;
        }
        let tq = c.tq;
        let shift = c.shift;
        let bsize = 8usize >> shift;
        let stride = c.bw * bsize;
        let off = by * bsize * stride + bx * bsize;
        write_block(&mut self.comps[ci].plane, off, stride, block, &self.fq[tq], self.qt[tq][0], shift, self.bits == 12);
    }
}

/// Dequantises and transforms one block into `plane` at `off`.
#[allow(clippy::too_many_arguments)]
fn write_block(plane: &mut [u8], off: usize, stride: usize, block: &[i16; 64], q: &[f32; 64], q0: u16, shift: u32, twelve: bool) {
    let (level, maxv, out_shift) = if twelve { (2048.0f32, 4095.0f32, 4) } else { (128.0, 255.0, 0) };
    if shift == 3 {
        let v = (block[0] as f32 * q0 as f32 / 8.0 + level).clamp(0.0, maxv) as u32;
        plane[off] = (v >> out_shift) as u8;
        return;
    }
    // A block with only its DC coefficient is flat.
    if super::simd::nonzero(block) <= 1 {
        let v = ((block[0] as f32 * q[0] + level).round().clamp(0.0, maxv) as u32 >> out_shift) as u8;
        let size = 8 >> shift;
        for y in 0..size {
            plane[off + y * stride..off + y * stride + size].fill(v);
        }
        return;
    }
    if shift > 0 {
        // The means of 2 x 2 or 4 x 4 samples.
        let half = super::simd::idct4x4(block, q, level);
        let byte = |v: f32| (((v + 0.5) as i32).clamp(0, maxv as i32) >> out_shift) as u8;
        if shift == 1 {
            for (y, row) in half.iter().enumerate() {
                plane[off + y * stride..][..4].copy_from_slice(&row.map(byte));
            }
        } else {
            for y in 0..2 {
                let of = |x: usize| byte((half[y * 2][x] + half[y * 2][x + 1] + half[y * 2 + 1][x] + half[y * 2 + 1][x + 1]) / 4.0);
                plane[off + y * stride..][..2].copy_from_slice(&[of(0), of(2)]);
            }
        }
        return;
    }
    super::simd::idct8x8_store(block, q, level, maxv as i32, out_shift, &mut plane[off..], stride);
}

impl Bits<'_> {
    #[inline]
    fn consume_bits(&mut self, s: u32) {
        let _ = self.bits(s.min(16));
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

/// The decoded planes of the components of an image, which give its rows.
pub struct Planes {
    pub width: u32,
    pub height: u32,
    /// Bytes of a pixel of the rows.
    pub components: u8,
    pub truncated: bool,
    planes: Vec<Vec<u8>>,
    /// Of each plane: its width, and how many of its samples there are to
    /// one of the image across (1 or 2; 0 for other numbers).
    strides: Vec<(usize, u8)>,
    maps_x: Vec<Vec<(u32, u32, u16)>>,
    maps_y: Vec<Vec<(u32, u32, u16)>>,
    /// Whether YCbCr (or YCCK) is to become RGB (or CMYK).
    transform: bool,
}

impl Decoder<'_> {
    fn planes(self, opts: &DecodeOptions) -> Planes {
        let shift = self.shift;
        let ow = self.width.div_ceil(1 << shift);
        let oh = self.height.div_ceil(1 << shift);
        let nc = self.comps.len();
        // Of each component: the size of its blocks, and what it has of the
        // samples of the image, with its own scale.
        let size: Vec<(usize, usize, usize)> = self.comps.iter().map(|c| (8usize >> c.shift, c.h << (shift - c.shift), c.v << (shift - c.shift))).collect();
        let transform = match opts.color_transform {
            Some(t) => t && (nc == 3 || nc == 4),
            None => match self.adobe {
                Some(t) => t != 0 && (nc == 3 || nc == 4),
                // RGB component ids mean no transform.
                None => nc == 3 && !(self.comps[0].id == b'R' && self.comps[1].id == b'G' && self.comps[2].id == b'B'),
            },
        };
        let maps_x = self.comps.iter().zip(&size).map(|(c, s)| upsample_map(ow, c.bw * s.0, s.1, self.hmax)).collect();
        let maps_y = self.comps.iter().zip(&size).map(|(c, s)| upsample_map(oh, c.bh * s.0, s.2, self.vmax)).collect();
        let strides = self.comps.iter().zip(&size).map(|(c, s)| (c.bw * s.0, if s.1 == self.hmax { 1 } else if s.1 * 2 == self.hmax { 2 } else { 0 })).collect();
        let planes = self.comps.into_iter().map(|c| c.plane).collect();
        Planes { width: ow as u32, height: oh as u32, components: if nc == 2 { 1 } else { nc as u8 }, truncated: self.truncated, planes, strides, maps_x, maps_y, transform }
    }
}

/// Memory for making rows of [`Planes`].
#[derive(Default)]
pub struct RowScratch {
    rows: Vec<Vec<u8>>,
    vrow: Vec<u16>,
}

impl Planes {
    /// The memory the planes take.
    pub fn bytes(&self) -> usize {
        self.planes.iter().map(Vec::len).sum()
    }

    /// Row `y` of the image: `components` bytes a pixel.
    pub fn row(&self, y: usize, o: &mut [u8], s: &mut RowScratch) {
        let (ow, nc) = (self.width as usize, self.planes.len());
        s.rows.resize_with(nc, Vec::new);
        let t = ycc_tables();
        for (ci, plane) in self.planes.iter().enumerate() {
            let (stride, across) = self.strides[ci];
            let (y0, y1, wy) = self.maps_y[ci][y];
            let r0 = &plane[y0 as usize * stride..(y0 as usize + 1) * stride];
            let r1 = &plane[y1 as usize * stride..(y1 as usize + 1) * stride];
            let row = &mut s.rows[ci];
            row.resize(ow, 0);
            let mx = &self.maps_x[ci];
            if across == 1 && wy == 0 {
                row.copy_from_slice(&r0[..ow]);
            } else if across == 2 && wy % 64 == 0 {
                // Vertical blend (weights in quarters), then the 2x
                // triangle filter (fancy upsampling), vectorised.
                let q = wy / 64;
                s.vrow.clear();
                s.vrow.extend(r0.iter().zip(r1).map(|(&a, &b)| a as u16 * (4 - q) + b as u16 * q));
                super::simd::upsample_h2(&s.vrow, row);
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
        let rows = &s.rows;
        match (nc, self.transform) {
            (1, _) | (2, _) => o[..ow].copy_from_slice(&rows[0][..ow]),
            (3, true) => super::simd::ycc_to_rgb(&rows[0][..ow], &rows[1][..ow], &rows[2][..ow], &mut o[..ow * 3]),
            (4, true) => {
                for x in 0..ow {
                    let yy = rows[0][x] as i32;
                    let (cb, cr) = (rows[1][x] as usize, rows[2][x] as usize);
                    o[x * 4] = 255 - clamp_u8(yy + t.cr_r[cr]);
                    o[x * 4 + 1] = 255 - clamp_u8(yy + ((t.cb_g[cb] + t.cr_g[cr]) >> 16));
                    o[x * 4 + 2] = 255 - clamp_u8(yy + t.cb_b[cb]);
                    o[x * 4 + 3] = rows[3][x];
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

    /// All the rows, made on all cores.
    pub fn image(&self) -> JpegImage {
        let (ow, oh, out_c) = (self.width as usize, self.height as usize, self.components as usize);
        let mut out = vec![0u8; ow * oh * out_c];
        if ow * out_c > 0 {
            super::par_bands(&mut out, ow * out_c, 32, |y0, band| {
                let mut s = RowScratch::default();
                for (dy, o) in band.chunks_exact_mut(ow * out_c).enumerate() {
                    self.row(y0 + dy, o, &mut s);
                }
            });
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
        let seg = data.get(p + 2..(p + len).min(data.len())).unwrap_or(&[]);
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
    d.known = opts.height;
    d.shift = match opts.scale_denom {
        8 => 3,
        4 => 2,
        2 => 1,
        _ => 0,
    };
    d.decode()?;
    Ok(d.planes(opts).image())
}

/// Decodes a JPEG image into the planes of its components, which give its
/// rows when they are asked for.
pub fn decode_planes(data: &[u8], opts: &DecodeOptions) -> Result<Planes, JpegError> {
    let mut d = Decoder::new(data);
    d.known = opts.height;
    d.shift = match opts.scale_denom {
        8 => 3,
        4 => 2,
        2 => 1,
        _ => 0,
    };
    d.decode()?;
    Ok(d.planes(opts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idct_dc_only() {
        let mut b = [0i16; 64];
        b[0] = 80;
        let mut q = [0f32; 64];
        q[0] = 1.0 / 8.0;
        let mut out = [0f32; 64];
        super::super::simd::idct8x8(&b, &q, &mut out);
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
