//! JPEG XR (HD Photo, ITU-T T.832) decoder.
//!
//! A port of the decoder in Microsoft's jxrlib (BSD 2-Clause, see
//! THIRD_PARTY.md): the container, image and plane headers, tiles in spatial
//! and frequency order, adaptive entropy coding, DC/LP/HP prediction, both
//! sets of inverse transform operators with overlap filtering, interleaved
//! and planar alpha, all internal colour formats, and output of every bit
//! depth converted to 8 bits as jxrlib's format converters do (floats from
//! linear scRGB to sRGB).

mod bits;
mod core;
mod huff;
mod transform;

use bits::Bits;
use self::core::*;
use transform::{inv_transform_mb, inv_transform_mb_alt, HardState, MbPos, TileGrid};

#[derive(Debug, Clone)]
pub struct JxrError(pub String);

impl std::fmt::Display for JxrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JPEG XR: {}", self.0)
    }
}

fn err<T>(m: &str) -> Result<T, JxrError> {
    Err(JxrError(m.into()))
}

/// A decoded image: 8-bit gray, RGB or CMYK samples, with alpha apart.
#[derive(Debug, Clone)]
pub struct JxrImage {
    pub width: u32,
    pub height: u32,
    /// 1 (gray), 3 (RGB) or 4 (CMYK).
    pub components: u8,
    pub data: Vec<u8>,
    pub alpha: Option<Vec<u8>>,
    /// Colour samples are premultiplied by alpha.
    pub premultiplied: bool,
}

/// Whether `data` is a JPEG XR file or a bare codestream.
pub fn is_jxr(data: &[u8]) -> bool {
    data.starts_with(b"II\xBC") || data.starts_with(b"WMPHOTO\0")
}

const MAX_PIXELS: u64 = 1 << 28;

// External colour formats beyond the internal ones.
const CF_RGBE: u8 = 8;

// Bit depths.
const BD_1: u8 = 0;
const BD_8: u8 = 1;
const BD_16: u8 = 2;
const BD_16S: u8 = 3;
const BD_16F: u8 = 4;
const BD_32: u8 = 5;
const BD_32S: u8 = 6;
const BD_32F: u8 = 7;
const BD_5: u8 = 8;
const BD_10: u8 = 9;
const BD_565: u8 = 10;
const BD_1ALT: u8 = 0xf;

// ---------------------------------------------------------------------------
// Container

struct Container<'a> {
    image: &'a [u8],
    alpha: Option<&'a [u8]>,
    premultiplied: bool,
    /// The container's orientation: as jxrlib (and Windows), the one in
    /// the codestream is ignored.
    orientation: u8,
}

fn le16(d: &[u8], p: usize) -> u32 {
    d.get(p..p + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32).unwrap_or(0)
}

fn le32(d: &[u8], p: usize) -> u32 {
    d.get(p..p + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0)
}

fn parse_container(d: &[u8]) -> Result<Container<'_>, JxrError> {
    if d.starts_with(b"WMPHOTO\0") {
        return Ok(Container { image: d, alpha: None, premultiplied: false, orientation: 0 });
    }
    if !d.starts_with(b"II\xBC") {
        return err("not a JPEG XR file");
    }
    let ifd = le32(d, 4) as usize;
    let n = le16(d, ifd) as usize;
    let (mut off, mut len, mut aoff, mut alen) = (0usize, 0usize, 0usize, 0usize);
    let mut orientation = 0u8;
    let mut guid = [0u8; 16];
    for i in 0..n.min(4096) {
        let e = ifd + 2 + i * 12;
        if e + 12 > d.len() {
            break;
        }
        let (tag, ty, count) = (le16(d, e), le16(d, e + 2), le32(d, e + 4));
        let value = if ty == 3 { le16(d, e + 8) } else { le32(d, e + 8) } as usize;
        match tag {
            0xbc01 if count == 16 => {
                if let Some(g) = d.get(value..value + 16) {
                    guid.copy_from_slice(g);
                }
            }
            0xbc02 if value < 8 => orientation = value as u8,
            0xbcc0 => off = value,
            0xbcc1 => len = value,
            0xbcc2 => aoff = value,
            0xbcc3 => alen = value,
            _ => {}
        }
    }
    let slice = |o: usize, l: usize| -> Option<&[u8]> {
        if o == 0 || o >= d.len() {
            return None;
        }
        let end = if l == 0 { d.len() } else { (o + l).min(d.len()) };
        Some(&d[o..end])
    };
    let Some(image) = slice(off, len) else { return err("no image data") };
    // 32bppPBGRA, 64bppPRGBA, 128bppPRGBAFloat; and 32bppPRGBA.
    const BASE: [u8; 15] = [0x24, 0xc3, 0xdd, 0x6f, 0x03, 0x4e, 0xfe, 0x4b, 0xb1, 0x85, 0x3d, 0x77, 0x76, 0x8d, 0xc9];
    const PRGBA: [u8; 16] = [0x50, 0xa6, 0xc4, 0x3c, 0x27, 0xa5, 0x37, 0x4d, 0xa9, 0x16, 0x31, 0x42, 0xc7, 0xeb, 0xed, 0xba];
    let premultiplied = (guid[..15] == BASE && matches!(guid[15], 0x10 | 0x17 | 0x1a)) || guid == PRGBA;
    Ok(Container { image, alpha: slice(aoff, alen), premultiplied, orientation })
}

// ---------------------------------------------------------------------------
// Headers

#[derive(Clone)]
struct ImageHeader {
    subversion: u32,
    hard_tiles: bool,
    frequency: bool,
    index_table: bool,
    overlap: u8,
    trim_flag: bool,
    /// Red and blue swapped in the 5/6/10-bit packed formats.
    rb_swapped: bool,
    alpha: bool,
    out_cf: u8,
    bd: u8,
    /// Image size (inscribed) and the extra pixels around it.
    width: usize,
    height: usize,
    extra: [usize; 4], // top, left, bottom, right
    tile_x: Vec<usize>,
    tile_y: Vec<usize>,
}

#[derive(Clone)]
struct PlaneHeader {
    cf: u8,
    scaled: bool,
    subband: u8,
    nch: usize,
    len_mantissa: u8,
    exp_bias: i8,
    qp_mode: u32,
    qp_dc: [u8; 16],
    qp_lp: [u8; 16],
    qp_hp: [u8; 16],
}

fn read_image_header(b: &mut Bits<'_>) -> Result<ImageHeader, JxrError> {
    if b.get(32) != u32::from_be_bytes(*b"WMPH") || b.get(32) != u32::from_be_bytes(*b"OTO\0") {
        return err("bad signature");
    }
    if b.get(4) != 1 {
        return err("unsupported codec version");
    }
    let subversion = b.get(4);
    if subversion != 0 && subversion != 1 && subversion != 9 {
        return err("unsupported codec sub-version");
    }
    let tiling = b.bool() != 0;
    let frequency = b.bool() != 0;
    let _orientation = b.get(3);
    let index_table = b.bool() != 0;
    let overlap = b.get(2) as u8;
    if overlap == 3 {
        return err("bad overlap mode");
    }
    let short = b.bool() != 0;
    let _long_word = b.bool();
    let inscribed = b.bool() != 0;
    let trim_flag = b.bool() != 0;
    let tile_stretch = b.bool() != 0;
    let rb_swapped = b.bool() != 0;
    let _reserved = b.bool();
    let alpha = b.bool() != 0;
    let out_cf = b.get(4) as u8;
    let mut bd = b.get(4) as u8;
    if bd == BD_1ALT {
        bd = BD_1;
    }
    let sz = if short { 16 } else { 32 };
    let mut width = b.get(sz) as usize + 1;
    let mut height = b.get(sz) as usize + 1;
    let mut extra = [0usize; 4];
    if !inscribed && width & 15 != 0 {
        extra[3] = 16 - (width & 15);
    }
    if !inscribed && height & 15 != 0 {
        extra[2] = 16 - (height & 15);
    }
    let (mut nv, mut nh) = (0usize, 0usize);
    if tiling {
        nv = b.get(12) as usize;
        nh = b.get(12) as usize;
    }
    if !index_table && (frequency || nv + nh > 0) {
        return err("tiles without an index table");
    }
    let tsz = if short { 8 } else { 16 };
    let mut tile_x = vec![0usize];
    for i in 0..nv {
        let v = b.get(tsz) as usize + tile_x[i];
        tile_x.push(v);
    }
    let mut tile_y = vec![0usize];
    for i in 0..nh {
        let v = b.get(tsz) as usize + tile_y[i];
        tile_y.push(v);
    }
    if tile_stretch {
        for _ in 0..(nv + 1) * (nh + 1) {
            b.get(8);
        }
    }
    if inscribed {
        for e in extra.iter_mut() {
            *e = b.get(6) as usize;
        }
    }
    if ((width + extra[1] + extra[3]) & 15) + ((height + extra[0] + extra[2]) & 15) != 0 {
        if (width & 15) + (height & 15) + extra[1] + extra[0] != 0 || width <= extra[3] || height <= extra[2] {
            return err("bad image window");
        }
        width -= extra[3];
        height -= extra[2];
    }
    b.align();
    Ok(ImageHeader { subversion, hard_tiles: subversion == 9, frequency, index_table, overlap, trim_flag, rb_swapped, alpha, out_cf, bd, width, height, extra, tile_x, tile_y })
}

fn read_qp_sb(b: &mut Bits<'_>, q: &mut [u8; 16], nch: usize) -> u32 {
    let mode = if nch > 1 { b.get(2) } else { 0 };
    q[0] = b.get(8) as u8;
    if mode == 1 {
        q[1] = b.get(8) as u8;
    } else if mode > 0 {
        for v in q.iter_mut().take(nch.min(16)).skip(1) {
            *v = b.get(8) as u8;
        }
    }
    mode
}

fn read_plane_header(b: &mut Bits<'_>, bd: u8) -> Result<PlaneHeader, JxrError> {
    let cf = b.get(3) as u8;
    if cf > NCOMPONENT || cf == 5 {
        return err("unsupported colour format");
    }
    let scaled = b.bool() != 0;
    let subband = b.get(4) as u8;
    if subband > SB_DC_ONLY {
        return err("unsupported subband mode");
    }
    let nch = match cf {
        Y_ONLY => 1,
        YUV_420 => {
            b.get(8);
            3
        }
        YUV_422 => {
            b.get(8);
            3
        }
        YUV_444 => {
            b.get(8);
            3
        }
        NCOMPONENT => {
            let n = b.get(4) as usize + 1;
            b.get(4);
            n
        }
        _ => 4,
    };
    let (mut len_mantissa, mut exp_bias) = (0u8, 0i8);
    match bd {
        BD_16 | BD_16S | BD_32 | BD_32S => len_mantissa = b.get(8) as u8,
        BD_32F => {
            len_mantissa = b.get(8) as u8;
            exp_bias = b.get(8) as u8 as i8;
        }
        _ => {}
    }
    let mut h = PlaneHeader { cf, scaled, subband, nch, len_mantissa, exp_bias, qp_mode: 0, qp_dc: [0; 16], qp_lp: [0; 16], qp_hp: [0; 16] };
    let mut m = 0u32;
    if b.bool() == 1 {
        m += read_qp_sb(b, &mut h.qp_dc, nch) << 3;
    } else {
        m += 1;
    }
    if subband != SB_DC_ONLY {
        if b.bool() == 0 {
            m += 0x200;
            if b.bool() == 1 {
                m += read_qp_sb(b, &mut h.qp_lp, nch) << 5;
            } else {
                m += 2;
            }
        } else {
            m += ((m & 1) << 1) + ((m & 0x18) << 2);
        }
        if subband != SB_NO_HIGHPASS {
            if b.bool() == 0 {
                m += 0x400;
                if b.bool() == 1 {
                    m += read_qp_sb(b, &mut h.qp_hp, nch) << 7;
                } else {
                    m += 4;
                }
            } else {
                m += ((m & 2) << 1) + ((m & 0x60) << 2);
            }
        }
    }
    if subband == SB_DC_ONLY {
        m |= 0x200;
    } else if subband == SB_NO_HIGHPASS {
        m |= 0x400;
    }
    if m & 0x600 == 0 {
        return err("bad quantiser mode");
    }
    h.qp_mode = m;
    b.align();
    Ok(h)
}

/// Variable-length word with escapes (GetVLWordEsc).
fn vlw(b: &mut Bits<'_>) -> usize {
    let s = b.get(8) as usize;
    if s == 0xfd || s == 0xfe || s == 0xff {
        0
    } else if s < 0xfb {
        (s << 8) | b.get(8) as usize
    } else {
        let mut v = 0usize;
        if s - 0xfb != 0 {
            v = (b.get(16) as usize) << 16;
            v = (v | b.get(16) as usize) << 16;
            v <<= 16;
        }
        v | ((b.get(16) as usize) << 16) | b.get(16) as usize
    }
}

// ---------------------------------------------------------------------------
// Planes

struct Plane {
    h: PlaneHeader,
    tiles: Vec<Tile>,
    ctx: Vec<Context>,
    mb: MbInfo,
    /// Prediction info per channel and macroblock.
    pred: Vec<Vec<PredInfo>>,
    /// HP steps per macroblock, for the transform.
    hpqp: Vec<[i32; 16]>,
    bufs: Vec<Vec<i32>>,
    hard: HardState,
}

impl Plane {
    fn new(h: PlaneHeader, ih: &ImageHeader, mbw: usize, mbh: usize) -> Self {
        let nv = ih.tile_x.len();
        let nch = h.nch;
        let mut t = Tile::new(nch);
        let m = h.qp_mode;
        if m & 1 == 0 {
            for c in 0..nch {
                t.dc[c][0].index = h.qp_dc[c];
            }
            format_quant(&mut t.dc, ((m >> 3) & 3) as u8, 0, true, h.scaled);
        }
        if h.subband != SB_DC_ONLY {
            if m & 2 == 0 {
                if m & 0x200 == 0 {
                    for c in 0..nch {
                        t.lp[c][0] = t.dc[c][0];
                    }
                } else {
                    for c in 0..nch {
                        t.lp[c][0].index = h.qp_lp[c];
                    }
                    format_quant(&mut t.lp, ((m >> 5) & 3) as u8, 0, true, h.scaled);
                }
            }
            if h.subband != SB_NO_HIGHPASS && m & 4 == 0 {
                if m & 0x400 == 0 {
                    for c in 0..nch {
                        t.hp[c][0] = t.lp[c][0];
                    }
                } else {
                    for c in 0..nch {
                        t.hp[c][0].index = h.qp_hp[c];
                    }
                    format_quant(&mut t.hp, ((m >> 7) & 3) as u8, 0, false, h.scaled);
                }
            }
        }
        let per = |ch: usize| if ch == 0 { 256 } else { chroma_len(h.cf) };
        let bufs = (0..nch).map(|c| vec![0i32; (mbh + 1) * mbw * per(c) + per(c)]).collect();
        Plane {
            tiles: vec![t; nv],
            ctx: (0..nv).map(|_| Context::new(h.cf)).collect(),
            mb: MbInfo::default(),
            pred: vec![vec![PredInfo::default(); mbw * mbh]; nch],
            hpqp: vec![[255; 16]; mbw * mbh],
            bufs,
            hard: HardState::default(),
            h,
        }
    }

    fn csb(&self) -> usize {
        match self.h.subband {
            SB_DC_ONLY => 1,
            SB_NO_HIGHPASS => 2,
            SB_NO_FLEXBITS => 3,
            _ => 4,
        }
    }

    fn tile_header_dc(&mut self, tc: usize, b: &mut Bits<'_>) {
        if self.h.qp_mode & 1 != 0 {
            let t = &mut self.tiles[tc];
            let mode = read_quant(&mut t.dc, b, 0);
            format_quant(&mut t.dc, mode, 0, true, self.h.scaled);
        }
    }

    fn tile_header_lp(&mut self, tc: usize, b: &mut Bits<'_>) {
        if self.h.subband != SB_DC_ONLY && self.h.qp_mode & 2 != 0 {
            let scaled = self.h.scaled;
            let t = &mut self.tiles[tc];
            let use_dc = b.get(1) == 1;
            t.bits_lp = 0;
            t.num_lp = 1;
            if use_dc {
                for c in 0..t.lp.len() {
                    t.lp[c][0] = t.dc[c][0];
                }
            } else {
                t.num_lp = b.get(4) as usize + 1;
                t.bits_lp = dquant_bits(t.num_lp);
                for i in 0..t.num_lp {
                    let mode = read_quant(&mut t.lp, b, i);
                    format_quant(&mut t.lp, mode, i, true, scaled);
                }
            }
        }
    }

    fn tile_header_hp(&mut self, tc: usize, b: &mut Bits<'_>) {
        let sb = self.h.subband;
        if sb != SB_DC_ONLY && sb != SB_NO_HIGHPASS && self.h.qp_mode & 4 != 0 {
            let scaled = self.h.scaled;
            let t = &mut self.tiles[tc];
            let use_lp = b.get(1) == 1;
            t.bits_hp = 0;
            t.num_hp = 1;
            if use_lp {
                t.num_hp = t.num_lp;
                for c in 0..t.hp.len() {
                    for i in 0..t.num_hp {
                        t.hp[c][i] = t.lp[c][i];
                    }
                }
            } else {
                t.num_hp = b.get(4) as usize + 1;
                t.bits_hp = dquant_bits(t.num_hp);
                for i in 0..t.num_hp {
                    let mode = read_quant(&mut t.hp, b, i);
                    format_quant(&mut t.hp, mode, i, false, scaled);
                }
            }
        }
    }

    /// Entropy decodes, predicts and dequantises macroblock (`mx`, `my`).
    #[allow(clippy::too_many_arguments)]
    fn decode_mb(&mut self, mx: usize, my: usize, mbw: usize, tc: usize, pos: &TilePos, spatial: bool, io: &mut Io<'_, '_>) -> Result<(), JxrError> {
        let h = &self.h;
        let decode_lp = h.subband != SB_DC_ONLY;
        let decode_hp = h.subband == SB_ALL || h.subband == SB_NO_FLEXBITS;
        let m = MbCtx {
            cf: h.cf,
            nch: h.nch,
            subband: h.subband,
            spatial,
            skip_flex: h.subband == SB_NO_FLEXBITS,
            tile: &self.tiles[tc],
            ctx_left: pos.ctx_left,
            ctx_top: pos.ctx_top,
            reset_context: pos.reset_context,
            reset_totals: pos.reset_totals,
        };
        let c = &mut self.ctx[tc];
        let mb = &mut self.mb;
        if !decode_dc(&m, c, io, mb) {
            return err("bad macroblock quantiser index");
        }
        if decode_lp && !decode_lp_fn(&m, c, io, mb) {
            return err("bad lowpass data");
        }
        let idx = my * mbw + mx;
        let nch = h.nch;
        let pick = |pred: &[Vec<PredInfo>], i: Option<usize>| -> [PredInfo; 16] {
            let mut a = [PredInfo::default(); 16];
            if let Some(i) = i {
                for (ch, v) in a.iter_mut().enumerate().take(nch.min(16)) {
                    *v = pred[ch][i];
                }
            }
            a
        };
        let left_i = (mx > 0).then(|| idx - 1);
        let top_i = (my > 0).then(|| idx - mbw);
        let tl_i = (mx > 0 && my > 0).then(|| idx - mbw - 1);
        let (left, top, tl) = (pick(&self.pred, left_i), pick(&self.pred, top_i), pick(&self.pred, tl_i));
        pred_dcac(&m, mb, &Neighbours { left: &left, top: &top, top_left: &tl });
        // The macroblock's coefficient buffers.
        let cf = h.cf;
        let mut parts: Vec<&mut [i32]> = self
            .bufs
            .iter_mut()
            .enumerate()
            .map(|(ch, b)| {
                let n = if ch == 0 { 256 } else { chroma_len(cf) };
                &mut b[idx * n..idx * n + n]
            })
            .collect();
        dequantize(&m, mb, &mut parts);
        if decode_hp {
            let mut lc = [0i32; 16];
            let mut tcb = [0i32; 16];
            for ch in 0..nch.min(16) {
                lc[ch] = left[ch].cbp;
                tcb[ch] = top[ch].cbp;
            }
            if !decode_hp_fn(&m, c, io, mb, &mut parts, &lc, &tcb) {
                return err("bad highpass data");
            }
            pred_ac(&m, mb, &mut parts);
            let chans = if cf == YUV_420 || cf == YUV_422 { 3 } else { nch };
            for ch in 0..chans.min(16) {
                self.pred[ch][idx].cbp = mb.cbp[ch];
            }
        }
        let mut out = [PredInfo::default(); 16];
        for (ch, o) in out.iter_mut().enumerate().take(nch.min(16)) {
            *o = self.pred[ch][idx];
        }
        update_pred(&m, mb, &mut out);
        for (ch, p) in out.into_iter().enumerate().take(nch.min(16)) {
            self.pred[ch][idx] = p;
        }
        let t = &self.tiles[tc];
        let mut q = [255i32; 16];
        if decode_hp {
            for (ch, v) in q.iter_mut().enumerate().take(nch.min(16)) {
                *v = t.hp[ch][mb.q_hp].qp;
            }
        }
        self.hpqp[idx] = q;
        Ok(())
    }
}

use self::core::{decode_hp as decode_hp_fn, decode_lp as decode_lp_fn};

/// Where a macroblock sits in the tiling (getTilePos).
struct TilePos {
    col: usize,
    row: usize,
    ctx_left: bool,
    ctx_top: bool,
    reset_context: bool,
    reset_totals: bool,
}

fn tile_pos(ih: &ImageHeader, mbw: usize, mx: usize, my: usize) -> TilePos {
    let col = ih.tile_x.iter().rposition(|&x| x <= mx).unwrap_or(0);
    let row = ih.tile_y.iter().rposition(|&y| y <= my).unwrap_or(0);
    let x0 = ih.tile_x[col];
    let mut reset = (mx - x0) & 0xf == 0;
    let reset_totals = reset;
    let next = ih.tile_x.get(col + 1).copied().unwrap_or(mbw);
    if mx + 1 == next {
        reset = true;
    }
    TilePos { col, row, ctx_left: mx == x0, ctx_top: my == ih.tile_y[row], reset_context: reset, reset_totals }
}

// ---------------------------------------------------------------------------
// Decoding

/// Decodes a codestream into its planes (primary, interleaved alpha).
struct Coded {
    ih: ImageHeader,
    planes: Vec<Plane>,
    mbw: usize,
    mbh: usize,
}

fn decode_codestream(cs: &[u8]) -> Result<Coded, JxrError> {
    let mut b = Bits::new(cs);
    let ih = read_image_header(&mut b)?;
    let ph = read_plane_header(&mut b, ih.bd)?;
    let alpha_h = if ih.alpha { Some(read_plane_header(&mut b, ih.bd)?) } else { None };
    let full_w = ih.width + ih.extra[1] + ih.extra[3];
    let full_h = ih.height + ih.extra[0] + ih.extra[2];
    if full_w as u64 * full_h as u64 > MAX_PIXELS {
        return err("image too large");
    }
    let mbw = full_w.div_ceil(16);
    let mbh = full_h.div_ceil(16);
    let increasing = |v: &[usize], n: usize| v.windows(2).all(|p| p[0] < p[1]) && v.last().is_some_and(|&l| l < n.max(1));
    if !increasing(&ih.tile_x, mbw) || !increasing(&ih.tile_y, mbh) {
        return err("bad tiles");
    }
    let mut planes = vec![Plane::new(ph, &ih, mbw, mbh)];
    if let Some(mut ah) = alpha_h {
        // The alpha plane is luminance only.
        ah.cf = Y_ONLY;
        ah.nch = 1;
        planes.push(Plane::new(ah, &ih, mbw, mbh));
    }
    let nv = ih.tile_x.len();
    let nh = ih.tile_y.len();
    let csb = planes[0].csb();
    let spatial = !ih.frequency;
    let nbio = if !ih.index_table {
        0
    } else if spatial {
        nv
    } else {
        nv * csb
    };
    // Index table and header size.
    let mut index = Vec::new();
    if nbio > 0 {
        if b.get(16) != 1 {
            return err("bad index table");
        }
        for _ in 0..nbio * nh {
            index.push(vlw(&mut b));
        }
    }
    let skip = vlw(&mut b);
    b.align();
    let header = skip + b.byte_pos();
    let mut streams: Vec<Bits<'_>> = Vec::new();
    for my in 0..mbh {
        for mx in 0..mbw {
            let pos = tile_pos(&ih, mbw, mx, my);
            if mx == 0 && my == ih.tile_y[pos.row] {
                // A new row of tiles: attach the packets, read their headers.
                streams.clear();
                if nbio == 0 {
                    streams.push(Bits::new(cs.get(header..).unwrap_or(&[])));
                } else {
                    for k in 0..nbio {
                        let o = index[nbio * pos.row + k].saturating_add(header);
                        streams.push(Bits::new(cs.get(o..).unwrap_or(&[])));
                    }
                }
                for k in 0..nv {
                    let packet = |s: &mut Bits<'_>| {
                        let ok = s.get(8) == 0 && s.get(8) == 0 && s.get(8) == 1;
                        s.get(8);
                        ok
                    };
                    let trim = if spatial {
                        let s = &mut streams[if nbio == 0 { 0 } else { k }];
                        if !packet(s) {
                            return err("bad tile packet");
                        }
                        if ih.trim_flag {
                            s.get(4) as i32
                        } else {
                            0
                        }
                    } else {
                        for band in 0..csb.min(3) {
                            if !packet(&mut streams[k * csb + band]) {
                                return err("bad tile packet");
                            }
                        }
                        if csb > 3 {
                            let s = &mut streams[k * csb + 3];
                            packet(s);
                            if ih.trim_flag {
                                s.get(4) as i32
                            } else {
                                0
                            }
                        } else {
                            0
                        }
                    };
                    for (pi, p) in planes.iter_mut().enumerate() {
                        p.ctx[k].reset();
                        if pi == 0 {
                            p.ctx[k].trim_flex = trim;
                        }
                    }
                }
            }
            let tc = pos.col;
            let bands = if nbio == 0 {
                Bands { dc: 0, lp: 0, ac: 0, fl: 0 }
            } else if spatial {
                Bands { dc: tc, lp: tc, ac: tc, fl: tc }
            } else {
                let k = tc * csb;
                Bands { dc: k, lp: if csb > 1 { k + 1 } else { k }, ac: if csb > 2 { k + 2 } else { k }, fl: if csb > 3 { k + 3 } else { k } }
            };
            if pos.ctx_left && pos.ctx_top {
                let (first, rest) = planes.split_at_mut(1);
                let mut both: Vec<&mut Plane> = vec![&mut first[0]];
                both.extend(rest.iter_mut());
                for p in both.iter_mut() {
                    p.tile_header_dc(tc, &mut streams[bands.dc]);
                }
                if csb > 1 {
                    for p in both.iter_mut() {
                        p.tile_header_lp(tc, &mut streams[bands.lp]);
                    }
                }
                if csb > 2 {
                    for p in both.iter_mut() {
                        p.tile_header_hp(tc, &mut streams[bands.ac]);
                    }
                }
            }
            let mut io = Io { s: &mut streams, bands };
            for p in planes.iter_mut() {
                p.decode_mb(mx, my, mbw, tc, &pos, spatial, &mut io)?;
            }
            if io.s.iter().any(|s| s.overrun()) {
                return err("truncated data");
            }
        }
    }
    // Inverse transform, macroblock by macroblock as the original does,
    // one past the last column and row to finish the overlap.
    let grid = TileGrid { hard: ih.hard_tiles, xs: &ih.tile_x, ys: &ih.tile_y };
    let last = mbw * mbh - 1;
    for p in planes.iter_mut() {
        let (cf, nch) = (p.h.cf, p.h.nch);
        for row in 0..=mbh {
            for col in 0..=mbw {
                let src = if row < mbh { row * mbw + col.min(mbw - 1) } else { last };
                let m = MbPos {
                    col,
                    row,
                    mbw,
                    mbh,
                    overlap: ih.overlap,
                    scaled: p.h.scaled,
                    hp_absent: p.h.subband == SB_NO_HIGHPASS || p.h.subband == SB_DC_ONLY,
                    hpqp: p.hpqp[src],
                };
                if ih.subversion == 0 {
                    inv_transform_mb(&mut p.bufs, cf, nch, &m);
                } else {
                    inv_transform_mb_alt(&mut p.bufs, cf, nch, &m, &grid, &mut p.hard);
                }
            }
        }
    }
    Ok(Coded { ih, planes, mbw, mbh })
}

// ---------------------------------------------------------------------------
// Output

/// Position of sample (x, y) of a full-resolution plane.
#[inline]
fn idx_cc(mbw: usize, x: usize, y: usize) -> usize {
    const IN: [[usize; 4]; 4] = [[0, 1, 5, 4], [2, 3, 7, 6], [10, 11, 15, 14], [8, 9, 13, 12]];
    ((y >> 4) * mbw + (x >> 4)) * 256 + 64 * ((x & 15) >> 2) + 16 * ((y & 15) >> 2) + IN[y & 3][x & 3]
}

/// Position of chroma sample (x, y) of a 4:2:0 (8×8) or 4:2:2 (8×16) plane.
#[inline]
fn idx_chroma(mbw: usize, cf: u8, x: usize, y: usize) -> usize {
    const IN: [[usize; 4]; 4] = [[0, 1, 5, 4], [2, 3, 7, 6], [10, 11, 15, 14], [8, 9, 13, 12]];
    if cf == YUV_420 {
        ((y >> 3) * mbw + (x >> 3)) * 64 + 32 * ((x & 7) >> 2) + 16 * ((y & 7) >> 2) + IN[y & 3][x & 3]
    } else {
        ((y >> 4) * mbw + (x >> 3)) * 128 + 64 * ((x & 7) >> 2) + 16 * ((y & 15) >> 2) + IN[y & 3][x & 3]
    }
}

/// One full-resolution row (`y`) of a 4:2:0 or 4:2:2 chroma plane, as
/// jxrlib's interpolateUV: vertically (4:2:0) even rows copied and odd ones
/// averaged, the last one repeated; then horizontally the same.
fn chroma_row(src: &[i32], cf: u8, mbw: usize, mbh: usize, y: usize, out: &mut [i32]) {
    let w = mbw * 16;
    let ch = mbh * 8;
    let k = y / 2;
    for c in (0..w).step_by(2) {
        out[c] = if cf == YUV_422 {
            src[idx_chroma(mbw, cf, c / 2, y)]
        } else if y % 2 == 0 || k + 1 >= ch {
            src[idx_chroma(mbw, cf, c / 2, k)]
        } else {
            ((src[idx_chroma(mbw, cf, c / 2, k)] as i64 + src[idx_chroma(mbw, cf, c / 2, k + 1)] as i64 + 1) >> 1) as i32
        };
    }
    let mut c = 1;
    while c + 2 < w {
        out[c] = ((out[c + 1] as i64 + out[c - 1] as i64 + 1) >> 1) as i32;
        c += 2;
    }
    out[w - 1] = out[w - 2];
}

fn half_to_float(h: u16) -> f32 {
    let s = ((h >> 15) & 1) as u32;
    let e = ((h >> 10) & 0x1f) as u32;
    let m = (h & 0x3ff) as u32;
    let bits = if e == 0 {
        s << 31
    } else if e == 31 {
        (s << 31) | (0xff << 23) | (m << 13)
    } else {
        (s << 31) | ((e + 112) << 23) | (m << 13)
    };
    f32::from_bits(bits)
}

fn pixel_to_float(v: i32, c: i8, lm: u8) -> f32 {
    let lm = (lm as u32).min(23);
    let lms = 1i32 << lm;
    let s = v >> 31;
    let t = (v ^ s).wrapping_sub(s);
    let mut e = ((t as u32) >> lm) as i32;
    let mut m = (t & (lms - 1)) | lms;
    if e == 0 {
        m ^= lms;
        e = 1;
    }
    e += 127 - c as i32;
    while m < lms && e > 1 && m > 0 {
        e -= 1;
        m <<= 1;
    }
    if m < lms {
        e = 0;
    } else {
        m ^= lms;
    }
    let m = (m as u32) << (23 - lm);
    f32::from_bits(((s as u32) & 0x8000_0000) | (((e as u32) & 0xff) << 23) | (m & 0x7f_ffff))
}

/// Linear scRGB to sRGB bytes (Convert_Float_To_U8).
fn float_to_u8(f: f32) -> u8 {
    if f.is_nan() || f <= 0.0 {
        0
    } else if f <= 0.003_130_8 {
        (255.0 * f * 12.92 + 0.5) as u8
    } else if f < 1.0 {
        // pow in double, the rest in float, as jxrlib computes it.
        let p = (f as f64).powf(1.0 / 2.4) as f32;
        (255.0f32 * (1.055f32 * p - 0.055f32) + 0.5f32) as u8
    } else {
        255
    }
}

fn alpha_float_to_u8(f: f32) -> u8 {
    if f.is_nan() || f <= 0.0 {
        0
    } else if f < 1.0 {
        (255.0 * f + 0.5) as u8
    } else {
        255
    }
}

/// How samples of one bit depth become bytes.
struct Depth {
    bd: u8,
    shift: i32,
    len: u8,
    exp_bias: i8,
}

impl Depth {
    /// The bias added before the shift (per jxrlib's output functions).
    fn bias(&self) -> i32 {
        let s = self.shift;
        let r3 = if s > 0 { 3 } else { 0 };
        let r4 = if s > 0 { 1 << (s - 1) } else { 0 };
        match self.bd {
            BD_8 => (128 << s) + r3,
            BD_16 => ((32768 >> self.len) << s) + r4,
            BD_32 => ((i32::MIN >> self.len.min(31)).wrapping_shl(s as u32)).wrapping_add(r4),
            BD_5 => (16 << s) + r3,
            BD_565 => (32 << s) + r3,
            BD_10 => (512 << s) + r3,
            _ => r3,
        }
    }

    /// A biased, shifted sample to a byte; `alpha` keeps floats linear.
    fn byte(&self, v: i32, alpha: bool) -> u8 {
        let conv = |f: f32| if alpha { alpha_float_to_u8(f) } else { float_to_u8(f) };
        match self.bd {
            BD_16 => (v.wrapping_shl(self.len as u32).clamp(0, 65535) >> 8) as u8,
            BD_16S => conv(v.wrapping_shl(self.len as u32).clamp(-32768, 32767) as f32 / 8192.0),
            BD_16F => {
                let s = v >> 31;
                let h = (((v & 0x7fff) ^ s) - s) as u16;
                conv(half_to_float(h))
            }
            BD_32 => (v.wrapping_shl(self.len as u32) as u32 >> 24) as u8,
            BD_32S => conv(v.wrapping_shl(self.len as u32) as f32 / 16_777_216.0),
            BD_32F => conv(pixel_to_float(v, self.exp_bias, self.len)),
            BD_5 => (v.clamp(0, 31) << 3) as u8,
            BD_10 => (v.clamp(0, 1023) >> 2) as u8,
            _ => v.clamp(0, 255) as u8,
        }
    }
}

/// Destination of decoded pixel (x, y) after the orientation.
fn orient(o: u8, x: usize, y: usize, w: usize, h: usize) -> (usize, usize) {
    let rev_x = matches!(o, 2 | 3 | 5 | 7);
    let rev_y = matches!(o, 1 | 3 | 4 | 5);
    let x2 = if rev_x { w - 1 - x } else { x };
    let y2 = if rev_y { h - 1 - y } else { y };
    if o > 3 {
        (y2, x2)
    } else {
        (x2, y2)
    }
}

/// Puts an image decoded upright into the container's orientation.
fn reorient(src: Vec<u8>, w: usize, h: usize, n: usize, orientation: u8) -> Vec<u8> {
    if orientation == 0 {
        return src;
    }
    let ow = if orientation > 3 { h } else { w };
    let mut out = vec![0u8; src.len()];
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = orient(orientation, x, y, w, h);
            let (s, d) = ((y * w + x) * n, (dy * ow + dx) * n);
            out[d..d + n].copy_from_slice(&src[s..s + n]);
        }
    }
    out
}

fn output(c: &Coded, alpha_plane: Option<&Coded>, premultiplied: bool, as_alpha: bool, orientation: u8) -> Result<JxrImage, JxrError> {
    let ih = &c.ih;
    let p = &c.planes[0];
    let (w, h) = (ih.width, ih.height);
    let (x0, y0) = (ih.extra[1], ih.extra[0]);
    let (mbw, mbh) = (c.mbw, c.mbh);
    let cf = p.h.cf;
    let out_cf = if cf == Y_ONLY { Y_ONLY } else { ih.out_cf };
    let shift = if p.h.scaled { 3 } else { 0 };
    let dep = Depth { bd: ih.bd, shift, len: p.h.len_mantissa, exp_bias: p.h.exp_bias };
    let bias = dep.bias();
    let ncomp: usize = match cf {
        Y_ONLY => 1,
        CMYK => 4,
        NCOMPONENT => match p.h.nch {
            3 => 3,
            4 => 4,
            _ => 1,
        },
        _ => 3,
    };
    let subsampled = cf == YUV_420 || cf == YUV_422;
    let fw = mbw * 16;
    let icc = |y: i32, u: i32, v: i32| -> (i32, i32, i32) {
        let (mut r, mut g, mut b) = (-(u as i64), y as i64, v as i64);
        g -= r >> 1;
        r -= ((b + 1) >> 1) - g;
        b += r;
        (r as i32, g as i32, b as i32)
    };
    let row_bytes = w * ncomp;
    let mut data = vec![0u8; w * h * ncomp];
    crate::codec::par_bands(&mut data, row_bytes.max(1), 8, |first, band| {
        let (mut cu, mut cv) = (vec![0i32; if subsampled { fw } else { 0 }], vec![0i32; if subsampled { fw } else { 0 }]);
        for (dy, row) in band.chunks_mut(row_bytes.max(1)).enumerate() {
            let sy = first + dy + y0;
            if subsampled {
                chroma_row(&p.bufs[1], cf, mbw, mbh, sy, &mut cu);
                chroma_row(&p.bufs[2], cf, mbw, mbh, sy, &mut cv);
            }
            for x in 0..w {
                let sx = x + x0;
                let i = idx_cc(mbw, sx, sy);
                let o = &mut row[x * ncomp..x * ncomp + ncomp];
                match ncomp {
                    1 if ih.bd == BD_1 => {
                        let th = if shift > 0 { 1 << (shift - 1) } else { 1 };
                        o[0] = if p.bufs[0][i] >= th { 255 } else { 0 };
                    }
                    1 => o[0] = dep.byte(p.bufs[0][i].wrapping_add(bias) >> shift, as_alpha),
                    3 if cf == NCOMPONENT => {
                        for (k, v) in o.iter_mut().enumerate() {
                            *v = dep.byte(p.bufs[k][i].wrapping_add(bias) >> shift, false);
                        }
                    }
                    3 => {
                        let (u, v) = if subsampled { (cu[sx], cv[sx]) } else { (p.bufs[1][i], p.bufs[2][i]) };
                        let ybias = if out_cf == CF_RGBE { bias - (128 << shift) } else { bias };
                        let (r, g, b) = icc(p.bufs[0][i].wrapping_add(ybias), u, v);
                        let (mut r, g, mut b) = (r >> shift, g >> shift, b >> shift);
                        // jxrlib packs red low unless swapped, and its converters
                        // read the low bits as blue.
                        if matches!(ih.bd, BD_5 | BD_565 | BD_10) && !ih.rb_swapped {
                            std::mem::swap(&mut r, &mut b);
                        }
                        if out_cf == CF_RGBE {
                            for (v, f) in o.iter_mut().zip(rgbe(r, g, b)) {
                                *v = float_to_u8(f);
                            }
                        } else if ih.bd == BD_565 {
                            o[0] = ((r >> 1).clamp(0, 31) << 3) as u8;
                            o[1] = (g.clamp(0, 63) << 2) as u8;
                            o[2] = ((b >> 1).clamp(0, 31) << 3) as u8;
                        } else {
                            for (v, s) in o.iter_mut().zip([r, g, b]) {
                                *v = dep.byte(s, false);
                            }
                        }
                    }
                    _ => {
                        if cf == CMYK {
                            let (b1, b2) = match ih.bd {
                                BD_8 => (128 << shift, bias - (128 << shift)),
                                BD_16 => ((32768 >> dep.len) << shift, bias - ((32768 >> dep.len) << shift)),
                                _ => (0, bias),
                            };
                            let mut m = -(p.bufs[0][i] as i64) + b1 as i64;
                            let mut cc = p.bufs[1][i] as i64;
                            let mut yy = -(p.bufs[2][i] as i64);
                            let mut k = p.bufs[3][i] as i64 + b2 as i64;
                            k -= (m + 1) >> 1;
                            m -= (cc >> 1) - k;
                            cc -= ((yy + 1) >> 1) - m;
                            yy += cc;
                            for (v, s) in o.iter_mut().zip([cc, m, yy, k]) {
                                *v = dep.byte(s as i32 >> shift, false);
                            }
                        } else {
                            for (k, v) in o.iter_mut().enumerate() {
                                *v = dep.byte(p.bufs[k][i].wrapping_add(bias) >> shift, false);
                            }
                        }
                    }
                }
            }
        }
    });
    // Alpha: interleaved plane, or a separate codestream.
    let alpha = if let Some(a) = c.planes.get(1) {
        // As jxrlib's outputMBRowAlpha, which always has the last word.
        let r = if shift > 0 { 1 << (shift - 1) } else { 0 };
        let abias = match ih.bd {
            BD_8 => (1 << (shift + 7)) + r,
            BD_16 => (1 << (shift + 15)) + r,
            _ => r,
        };
        let mut v = vec![0u8; w * h];
        crate::codec::par_bands(&mut v, w.max(1), 16, |first, band| {
            for (dy, row) in band.chunks_mut(w.max(1)).enumerate() {
                for (x, o) in row.iter_mut().enumerate() {
                    let i = idx_cc(mbw, x + x0, first + dy + y0);
                    let s = a.bufs[0][i].wrapping_add(abias) >> shift;
                    *o = if ih.bd == BD_16 { (s.wrapping_shl(dep.len as u32).clamp(0, 65535) >> 8) as u8 } else { dep.byte(s, true) };
                }
            }
        });
        Some(reorient(v, w, h, 1, orientation))
    } else if let Some(ac) = alpha_plane {
        let img = output(ac, None, false, true, orientation)?;
        let (ow, oh) = if orientation > 3 { (h, w) } else { (w, h) };
        if img.width as usize == ow && img.height as usize == oh && img.components == 1 {
            Some(img.data)
        } else {
            None
        }
    } else {
        None
    };
    let (ow, oh) = if orientation > 3 { (h, w) } else { (w, h) };
    Ok(JxrImage { width: ow as u32, height: oh as u32, components: ncomp as u8, data: reorient(data, w, h, ncomp, orientation), alpha, premultiplied })
}

/// RGBE output as floats (inverseConvertRGBE, then RGBE to float).
fn rgbe(r: i32, g: i32, b: i32) -> [f32; 3] {
    let conv = |f: i32| -> (u8, u8) {
        if f <= 0 {
            (0, 0)
        } else if (f >> 7) > 1 {
            (((f & 0x7f) | 0x80) as u8, (f >> 7).min(255) as u8)
        } else {
            (f as u8, 1)
        }
    };
    let (mut m, e): (Vec<u8>, Vec<u8>) = [conv(r), conv(g), conv(b)].into_iter().unzip();
    let emax = *e.iter().max().unwrap_or(&0);
    for k in 0..3 {
        if emax > e[k] {
            let s = (emax - e[k]) as u32;
            m[k] = (((m[k] as u32) * 2 + 1) >> (s + 1).min(31)) as u8;
        }
    }
    if emax == 0 {
        return [0.0; 3];
    }
    let f = 2f32.powi(emax as i32 - 136);
    [m[0] as f32 * f, m[1] as f32 * f, m[2] as f32 * f]
}

/// Decodes a JPEG XR file (or bare codestream) to 8-bit samples.
pub fn decode(data: &[u8]) -> Result<JxrImage, JxrError> {
    let ct = parse_container(data)?;
    let coded = decode_codestream(ct.image)?;
    let alpha = match ct.alpha {
        Some(a) if coded.planes.len() == 1 => decode_codestream(a).ok(),
        _ => None,
    };
    output(&coded, alpha.as_ref(), ct.premultiplied, false, ct.orientation)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fnv(parts: &[&[u8]]) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for p in parts {
            for &b in p.iter() {
                h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
            }
        }
        h
    }

    // Both fixtures were made with jxrlib's JxrEncApp; the hashes are of
    // output checked byte for byte against its JxrDecApp.

    /// Frequency order, 2×2 tiles, 4:2:0, two-level overlap (sub-version 1).
    #[test]
    fn tiled_420_overlap2_matches_jxrlib() {
        let i = decode(include_bytes!("testdata/tiles420.jxr")).unwrap();
        assert_eq!((i.width, i.height, i.components), (61, 45, 3));
        assert!(i.alpha.is_none());
        assert_eq!(fnv(&[&i.data]), 0xb249_4672_b892_42ec);
    }

    /// Spatial order, 4:2:2, interleaved alpha, original operators
    /// (sub-version 0).
    #[test]
    fn interleaved_alpha_original_operators_match_jxrlib() {
        let i = decode(include_bytes!("testdata/alpha422_v0.jxr")).unwrap();
        assert_eq!((i.width, i.height, i.components), (61, 45, 3));
        let a = i.alpha.as_ref().unwrap();
        assert_eq!(fnv(&[&i.data, a]), 0xa678_a1e2_0477_2f59);
    }

    #[test]
    fn corrupt_input_does_not_panic() {
        let orig = include_bytes!("testdata/alpha422_v0.jxr");
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..200 {
            let mut d = orig.to_vec();
            for _ in 0..4 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let i = (seed as usize) % d.len();
                d[i] = (seed >> 32) as u8;
            }
            let _ = decode(&d);
            let _ = decode(&d[..d.len() / 2]);
        }
    }
}
