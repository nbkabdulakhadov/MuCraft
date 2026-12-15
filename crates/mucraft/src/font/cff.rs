//! CFF (Compact Font Format) font programs and Type 2 charstrings.
//!
//! Parses bare CFF data as found in PDF `FontFile3` streams (`/Type1C`,
//! `/CIDFontType0C`) and in OpenType `CFF ` tables, and interprets Type 2
//! charstrings into glyph outlines. Implemented from Adobe Technical Note
//! #5176 (CFF) and #5177 (Type 2 charstrings). Only the first font of a
//! FontSet is used.
//!
//! Every INDEX, offset and operand is bounds-checked: malformed or truncated
//! data produces an error (or an empty/partial result), never a panic.
//! Charstring interpretation is limited in subroutine depth, operand stack
//! size and total work per glyph, so hostile fonts cannot loop forever.

use std::sync::OnceLock;

#[path = "cff_subset.rs"]
mod subset;
pub(crate) use subset::cff_from_outlines;

use super::data::FontData;
use super::outline::OutlineSink;
use super::std_strings::{
    EXPERT_CHARSET, EXPERT_ENCODING_SIDS, EXPERT_SUBSET_CHARSET, ISO_ADOBE_LEN, NUM_STD_STRINGS,
    STANDARD_ENCODING_SIDS, STD_STRINGS,
};
pub use super::std_strings::STANDARD_ENCODING;

/// Error produced when a font program cannot be parsed.
#[derive(Debug, Clone)]
pub struct FontError(pub String);

impl std::fmt::Display for FontError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "font error: {}", self.0)
    }
}

impl std::error::Error for FontError {}

fn font_err(msg: &str) -> FontError {
    FontError(msg.to_string())
}

/// FontMatrix used when a font does not specify one.
pub(crate) const DEFAULT_FONT_MATRIX: [f32; 6] = [0.001, 0.0, 0.0, 0.001, 0.0, 0.0];

/// Charset entry meaning "this glyph has no name".
const NO_SID: u16 = u16::MAX;

// ---------------------------------------------------------------------------
// Low level readers
// ---------------------------------------------------------------------------

fn rd_u16(d: &[u8], p: usize) -> Option<u16> {
    let b = d.get(p..p.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

fn rd_off(d: &[u8], p: usize, size: u8) -> Option<usize> {
    let b = d.get(p..p.checked_add(size as usize)?)?;
    Some(b.iter().fold(0usize, |v, &x| (v << 8) | x as usize))
}

/// A CFF INDEX structure, located inside the font data.
#[derive(Clone, Copy, Debug, Default)]
struct Index {
    count: u32,
    off_size: u8,
    /// Position of the offset array.
    offsets: usize,
    /// Position of the byte preceding the object data (offsets are 1-based).
    base: usize,
    /// First byte after the INDEX (clamped to the data length).
    end: usize,
}

impl Index {
    fn parse(d: &[u8], pos: usize) -> Option<Index> {
        let count = rd_u16(d, pos)? as u32;
        if count == 0 {
            let p = pos + 2;
            return Some(Index { count: 0, off_size: 1, offsets: p, base: p, end: p });
        }
        let off_size = *d.get(pos + 2)?;
        if !(1..=4).contains(&off_size) {
            return None;
        }
        let offsets = pos + 3;
        let arr_end = offsets.checked_add((count as usize + 1) * off_size as usize)?;
        if arr_end > d.len() {
            return None;
        }
        let base = arr_end - 1;
        let last = rd_off(d, offsets + count as usize * off_size as usize, off_size)?;
        let end = base.saturating_add(last).clamp(arr_end, d.len());
        Some(Index { count, off_size, offsets, base, end })
    }

    fn get<'a>(&self, d: &'a [u8], i: u32) -> Option<&'a [u8]> {
        if i >= self.count {
            return None;
        }
        let os = self.off_size as usize;
        let a = rd_off(d, self.offsets + i as usize * os, self.off_size)?;
        let b = rd_off(d, self.offsets + (i as usize + 1) * os, self.off_size)?;
        if a == 0 || b < a {
            return None;
        }
        d.get(self.base.checked_add(a)?..self.base.checked_add(b)?)
    }
}

fn subr_bias(count: u32) -> i32 {
    if count < 1240 {
        107
    } else if count < 33900 {
        1131
    } else {
        32768
    }
}

// ---------------------------------------------------------------------------
// DICT parsing
// ---------------------------------------------------------------------------

const MAX_DICT_OPERANDS: usize = 48;

/// Calls `f(op, operands)` for each operator of a DICT. Two-byte operators
/// are reported as `1200 + second byte`.
fn parse_dict(d: &[u8], mut f: impl FnMut(u16, &[f64])) {
    let mut ops = [0f64; MAX_DICT_OPERANDS];
    let mut n = 0usize;
    let mut i = 0usize;
    while i < d.len() {
        let b0 = d[i];
        let v = match b0 {
            0..=21 => {
                let op = if b0 == 12 {
                    i += 1;
                    match d.get(i) {
                        Some(&b1) => 1200 + b1 as u16,
                        None => break,
                    }
                } else {
                    b0 as u16
                };
                i += 1;
                f(op, &ops[..n]);
                n = 0;
                continue;
            }
            28 => {
                let Some(x) = rd_u16(d, i + 1) else { break };
                i += 3;
                x as i16 as f64
            }
            29 => {
                let Some(b) = d.get(i + 1..i + 5) else { break };
                i += 5;
                i32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f64
            }
            30 => {
                let (v, len) = parse_real(&d[i + 1..]);
                i += 1 + len;
                v
            }
            32..=246 => {
                i += 1;
                b0 as f64 - 139.0
            }
            247..=254 => {
                let Some(&b1) = d.get(i + 1) else { break };
                i += 2;
                if b0 <= 250 {
                    (b0 as f64 - 247.0) * 256.0 + b1 as f64 + 108.0
                } else {
                    -(b0 as f64 - 251.0) * 256.0 - b1 as f64 - 108.0
                }
            }
            _ => {
                // Reserved byte: skip it and drop pending operands.
                i += 1;
                n = 0;
                continue;
            }
        };
        if n < MAX_DICT_OPERANDS {
            ops[n] = v;
            n += 1;
        }
    }
}

/// Decodes a DICT real number (nibble encoded); returns the value and the
/// number of bytes consumed.
fn parse_real(d: &[u8]) -> (f64, usize) {
    let mut buf = [0u8; 64];
    let mut len = 0usize;
    let mut push = |c: u8, buf: &mut [u8; 64]| {
        if len < buf.len() {
            buf[len] = c;
            len += 1;
        }
    };
    let mut i = 0usize;
    'outer: while i < d.len() {
        let byte = d[i];
        i += 1;
        for nib in [byte >> 4, byte & 15] {
            match nib {
                0..=9 => push(b'0' + nib, &mut buf),
                0xa => push(b'.', &mut buf),
                0xb => push(b'E', &mut buf),
                0xc => {
                    push(b'E', &mut buf);
                    push(b'-', &mut buf);
                }
                0xd => {}
                0xe => push(b'-', &mut buf),
                _ => break 'outer,
            }
        }
    }
    let v = std::str::from_utf8(&buf[..len.min(64)])
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    (v, i)
}

fn to_off(v: f64) -> Option<usize> {
    (v.is_finite() && v >= 0.0 && v <= u32::MAX as f64).then_some(v as usize)
}

fn last_off(a: &[f64]) -> Option<usize> {
    a.last().copied().and_then(to_off)
}

fn matrix_from(a: &[f64]) -> Option<[f32; 6]> {
    if a.len() < 6 {
        return None;
    }
    let a = &a[a.len() - 6..];
    Some([a[0] as f32, a[1] as f32, a[2] as f32, a[3] as f32, a[4] as f32, a[5] as f32])
}

#[derive(Default)]
struct TopDict {
    charset: Option<usize>,
    encoding: Option<usize>,
    charstrings: Option<usize>,
    private: Option<(usize, usize)>,
    font_matrix: Option<[f32; 6]>,
    charstring_type: Option<i32>,
    ros: bool,
    fd_array: Option<usize>,
    fd_select: Option<usize>,
}

fn parse_top_dict(d: &[u8]) -> TopDict {
    let mut t = TopDict::default();
    parse_dict(d, |op, a| match op {
        15 => t.charset = last_off(a),
        16 => t.encoding = last_off(a),
        17 => t.charstrings = last_off(a),
        18 => {
            if a.len() >= 2 {
                if let (Some(size), Some(off)) = (to_off(a[a.len() - 2]), to_off(a[a.len() - 1])) {
                    t.private = Some((size, off));
                }
            }
        }
        1206 => t.charstring_type = a.last().map(|&v| v as i32),
        1207 => t.font_matrix = matrix_from(a),
        1230 => t.ros = true,
        1236 => t.fd_array = last_off(a),
        1237 => t.fd_select = last_off(a),
        _ => {}
    });
    t
}

/// Per-Private-DICT data needed to run charstrings.
#[derive(Clone, Copy, Debug)]
struct Private {
    subrs: Index,
    /// Where the DICT is in the font data.
    dict: (usize, usize),
    bias: i32,
    default_width: f32,
    nominal_width: f32,
    /// For CID fonts: maps this FD's glyph space into the glyph space implied
    /// by [`CffFont::font_matrix`] (only set when the FD matrices differ).
    xform: Option<[f32; 6]>,
}

impl Default for Private {
    fn default() -> Self {
        Private { subrs: Index::default(), dict: (0, 0), bias: 107, default_width: 0.0, nominal_width: 0.0, xform: None }
    }
}

fn parse_private(d: &[u8], size_off: Option<(usize, usize)>) -> Private {
    let mut p = Private::default();
    let Some((size, off)) = size_off else { return p };
    if off >= d.len() {
        return p;
    }
    let end = off.saturating_add(size).min(d.len());
    p.dict = (off, end);
    let mut subrs_off = None;
    parse_dict(&d[off..end], |op, a| match op {
        19 => subrs_off = last_off(a),
        20 => p.default_width = a.last().map_or(0.0, |&v| v as f32),
        21 => p.nominal_width = a.last().map_or(0.0, |&v| v as f32),
        _ => {}
    });
    if let Some(so) = subrs_off.filter(|&so| so > 0) {
        if let Some(idx) = off.checked_add(so).and_then(|pos| Index::parse(d, pos)) {
            p.subrs = idx;
            p.bias = subr_bias(idx.count);
        }
    }
    p
}

fn parse_charset(d: &[u8], off: Option<usize>, n: usize, is_cid: bool) -> Vec<u16> {
    let mut v: Vec<u16> = Vec::with_capacity(n);
    let predefined: Option<&[u16]> = if is_cid {
        None
    } else {
        match off.unwrap_or(0) {
            0 => {
                v.extend((0..n.min(ISO_ADOBE_LEN)).map(|g| g as u16));
                None
            }
            1 => Some(&EXPERT_CHARSET),
            2 => Some(&EXPERT_SUBSET_CHARSET),
            _ => None,
        }
    };
    if let Some(p) = predefined {
        v.extend(p.iter().take(n));
    } else if let Some(o) = off.filter(|&o| o > 2) {
        v.push(0);
        let fmt = d.get(o).copied();
        let mut pos = o + 1;
        match fmt {
            Some(0) => {
                while v.len() < n {
                    let Some(s) = rd_u16(d, pos) else { break };
                    v.push(s);
                    pos += 2;
                }
            }
            Some(f @ (1 | 2)) => {
                while v.len() < n {
                    let Some(first) = rd_u16(d, pos) else { break };
                    let nleft = if f == 1 {
                        d.get(pos + 2).map(|&b| b as usize)
                    } else {
                        rd_u16(d, pos + 2).map(|x| x as usize)
                    };
                    let Some(nleft) = nleft else { break };
                    pos += if f == 1 { 3 } else { 4 };
                    for k in 0..=nleft {
                        let s = first as usize + k;
                        if v.len() >= n || s > 0xFFFF {
                            break;
                        }
                        v.push(s as u16);
                    }
                }
            }
            _ => {}
        }
    }
    while v.len() < n {
        let g = v.len();
        v.push(if is_cid { g as u16 } else { NO_SID });
    }
    v.truncate(n);
    v
}

fn parse_fd_select(d: &[u8], off: Option<usize>, n: usize, nfds: usize) -> Vec<u8> {
    let mut v = vec![0u8; n];
    let Some(o) = off else { return v };
    match d.get(o) {
        Some(0) => {
            for (g, fd) in v.iter_mut().enumerate() {
                *fd = d.get(o + 1 + g).copied().unwrap_or(0);
            }
        }
        Some(3) => {
            let nranges = rd_u16(d, o + 1).unwrap_or(0) as usize;
            let mut p = o + 3;
            for _ in 0..nranges {
                let (Some(first), Some(&fd), Some(next)) = (rd_u16(d, p), d.get(p + 2), rd_u16(d, p + 3)) else {
                    break;
                };
                let (first, next) = (first as usize, (next as usize).min(n));
                if first < next {
                    v[first..next].fill(fd);
                }
                p += 3;
            }
        }
        _ => {}
    }
    for fd in v.iter_mut() {
        if *fd as usize >= nfds {
            *fd = 0;
        }
    }
    v
}

// ---------------------------------------------------------------------------
// Matrices
// ---------------------------------------------------------------------------

/// `a` followed by `b` (PostScript `[a b c d e f]` convention).
fn mat_mul(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

fn mat_det(m: [f32; 6]) -> f32 {
    m[0] * m[3] - m[1] * m[2]
}

fn mat_inv(m: [f32; 6]) -> Option<[f32; 6]> {
    let det = mat_det(m);
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let r = [
        m[3] / det,
        -m[1] / det,
        -m[2] / det,
        m[0] / det,
        (m[2] * m[5] - m[3] * m[4]) / det,
        (m[1] * m[4] - m[0] * m[5]) / det,
    ];
    r.iter().all(|v| v.is_finite()).then_some(r)
}

fn mat_valid(m: [f32; 6]) -> bool {
    m.iter().all(|v| v.is_finite()) && mat_det(m).abs() > 1e-14
}

/// Effective glyph-space -> text-space matrix of a CID font FD.
fn combine_matrices(top: Option<[f32; 6]>, fd: Option<[f32; 6]>) -> [f32; 6] {
    let top = top.filter(|&m| mat_valid(m));
    let fd = fd.filter(|&m| mat_valid(m));
    let m = match (top, fd) {
        (None, None) => DEFAULT_FONT_MATRIX,
        (Some(t), None) => t,
        (None, Some(f)) => f,
        (Some(t), Some(f)) => {
            let m = mat_mul(f, t);
            // Both scaled to 1/1000 em is a common authoring bug; the product
            // would be invisible. Trust the FD matrix then.
            if mat_det(m).abs() < 1e-10 {
                f
            } else {
                m
            }
        }
    };
    if mat_valid(m) {
        m
    } else {
        DEFAULT_FONT_MATRIX
    }
}

fn mat_approx_eq(a: [f32; 6], b: [f32; 6]) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() <= 1e-6 * x.abs().max(y.abs()).max(1e-3))
}

// ---------------------------------------------------------------------------
// The font
// ---------------------------------------------------------------------------

/// A parsed CFF font program (the first font of the FontSet).
pub struct CffFont {
    data: FontData,
    num_glyphs: u16,
    charstring_type: i32,
    charstrings: Index,
    gsubrs: Index,
    gbias: i32,
    strings: Index,
    /// One entry for name-keyed fonts, one per FD for CID-keyed fonts.
    privates: Vec<Private>,
    /// CID fonts: glyph -> FD index (empty for name-keyed fonts).
    fd_select: Vec<u8>,
    /// glyph -> SID (name-keyed) or CID (CID-keyed).
    charset: Vec<u16>,
    is_cid: bool,
    font_matrix: [f32; 6],
    encoding_off: usize,
    name_order: OnceLock<Vec<u16>>,
    cid_to_gid: OnceLock<Vec<u16>>,
}

impl std::fmt::Debug for CffFont {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CffFont")
            .field("num_glyphs", &self.num_glyphs)
            .field("is_cid", &self.is_cid)
            .field("font_matrix", &self.font_matrix)
            .finish_non_exhaustive()
    }
}

impl CffFont {
    /// Parses bare CFF data (PDF `FontFile3` /Type1C or /CIDFontType0C, or
    /// the bytes of an OpenType `CFF ` table).
    pub fn parse(data: FontData) -> Result<CffFont, FontError> {
        let d: &[u8] = &data;
        if d.len() < 4 {
            return Err(font_err("CFF data too short"));
        }
        match d[0] {
            1 => {}
            2 => return Err(font_err("CFF2 fonts are not supported")),
            _ => return Err(font_err("not a CFF font (bad major version)")),
        }
        let hdr_size = (d[2] as usize).max(4);
        let names = Index::parse(d, hdr_size).ok_or_else(|| font_err("bad CFF Name INDEX"))?;
        let tops = Index::parse(d, names.end).ok_or_else(|| font_err("bad CFF Top DICT INDEX"))?;
        let top_data = tops.get(d, 0).ok_or_else(|| font_err("missing CFF Top DICT"))?;
        let strings = Index::parse(d, tops.end);
        let gsubrs = strings.and_then(|s| Index::parse(d, s.end)).unwrap_or_default();
        let strings = strings.unwrap_or_default();
        let top = parse_top_dict(top_data);

        let charstrings = top
            .charstrings
            .and_then(|o| Index::parse(d, o))
            .filter(|i| i.count > 0)
            .ok_or_else(|| font_err("missing or bad CFF CharStrings INDEX"))?;
        let n = charstrings.count.min(u16::MAX as u32) as usize;
        let is_cid = top.ros;
        let charset = parse_charset(d, top.charset, n, is_cid);

        let mut privates = Vec::new();
        let mut fd_select = Vec::new();
        let font_matrix;
        if is_cid {
            let mut fd_matrices = Vec::new();
            if let Some(fda) = top.fd_array.and_then(|o| Index::parse(d, o)) {
                for i in 0..fda.count.min(256) {
                    let fd = fda.get(d, i).map(parse_top_dict).unwrap_or_default();
                    privates.push(parse_private(d, fd.private));
                    fd_matrices.push(fd.font_matrix);
                }
            }
            if privates.is_empty() {
                privates.push(parse_private(d, top.private));
                fd_matrices.push(None);
            }
            let base = combine_matrices(top.font_matrix, fd_matrices[0]);
            if let Some(base_inv) = mat_inv(base) {
                for (p, m) in privates.iter_mut().zip(fd_matrices.iter()) {
                    let mi = combine_matrices(top.font_matrix, *m);
                    if !mat_approx_eq(mi, base) {
                        let rel = mat_mul(mi, base_inv);
                        p.xform = rel.iter().all(|v| v.is_finite()).then_some(rel);
                    }
                }
            }
            font_matrix = base;
            if privates.len() > 1 {
                fd_select = parse_fd_select(d, top.fd_select, n, privates.len());
            }
        } else {
            privates.push(parse_private(d, top.private));
            font_matrix = top.font_matrix.filter(|&m| mat_valid(m)).unwrap_or(DEFAULT_FONT_MATRIX);
        }

        Ok(CffFont {
            num_glyphs: n as u16,
            charstring_type: top.charstring_type.unwrap_or(2),
            charstrings,
            gbias: subr_bias(gsubrs.count),
            gsubrs,
            strings,
            privates,
            fd_select,
            charset,
            is_cid,
            font_matrix,
            encoding_off: top.encoding.unwrap_or(0),
            name_order: OnceLock::new(),
            cid_to_gid: OnceLock::new(),
            data,
        })
    }

    /// Number of glyphs (CharStrings count).
    pub fn num_glyphs(&self) -> u16 {
        self.num_glyphs
    }

    /// Glyph space -> text space matrix. For CID fonts this is the top DICT
    /// matrix combined with the matrix of the first FDArray font; glyphs of
    /// FDs with a different matrix are transformed into that same glyph space
    /// by [`glyph_outline`](Self::glyph_outline) and
    /// [`advance_width`](Self::advance_width).
    pub fn font_matrix(&self) -> [f32; 6] {
        self.font_matrix
    }

    /// Whether this is a CID-keyed font (top DICT has ROS).
    pub fn is_cid(&self) -> bool {
        self.is_cid
    }

    /// Maps a CID to a glyph index through the charset. For name-keyed fonts
    /// the CID is taken as a glyph index.
    pub fn gid_for_cid(&self, cid: u16) -> Option<u16> {
        if !self.is_cid {
            return (cid < self.num_glyphs).then_some(cid);
        }
        let map = self.cid_to_gid.get_or_init(|| {
            let max = self.charset.iter().copied().max().unwrap_or(0) as usize;
            let mut m = vec![u16::MAX; max + 1];
            for (g, &c) in self.charset.iter().enumerate() {
                let e = &mut m[c as usize];
                if *e == u16::MAX {
                    *e = g as u16;
                }
            }
            m
        });
        map.get(cid as usize).copied().filter(|&g| g != u16::MAX)
    }

    fn sid_str(&self, sid: u16) -> Option<&str> {
        if sid == NO_SID {
            return None;
        }
        if (sid as usize) < NUM_STD_STRINGS {
            return Some(STD_STRINGS[sid as usize]);
        }
        let b = self.strings.get(&self.data, sid as u32 - NUM_STD_STRINGS as u32)?;
        std::str::from_utf8(b).ok()
    }

    /// Glyph name from the charset (name-keyed fonts only).
    pub fn glyph_name(&self, gid: u16) -> Option<&str> {
        if self.is_cid {
            return None;
        }
        self.sid_str(*self.charset.get(gid as usize)?)
    }

    /// Glyph index for a glyph name (name-keyed fonts only). If several
    /// glyphs share the name, the lowest index wins.
    pub fn gid_for_name(&self, name: &str) -> Option<u16> {
        if self.is_cid {
            return None;
        }
        let order = self.name_order.get_or_init(|| {
            let mut v: Vec<(u16, &str)> =
                (0..self.num_glyphs).filter_map(|g| Some((g, self.glyph_name(g)?))).collect();
            v.sort_by(|a, b| a.1.cmp(b.1).then(a.0.cmp(&b.0)));
            v.into_iter().map(|(g, _)| g).collect()
        });
        let i = order.partition_point(|&g| self.glyph_name(g).unwrap_or("") < name);
        let g = *order.get(i)?;
        (self.glyph_name(g) == Some(name)).then_some(g)
    }

    /// Glyph index of the first glyph whose charset SID is `sid`.
    fn gid_for_sid(&self, sid: u16) -> Option<u16> {
        if self.is_cid || sid == 0 {
            return None;
        }
        self.charset.iter().position(|&s| s == sid).map(|g| g as u16)
    }

    /// Glyph for a StandardEncoding code (used by `seac`-style endchar).
    fn gid_for_std_code(&self, code: u8) -> Option<u16> {
        self.gid_for_sid(STANDARD_ENCODING_SIDS[code as usize])
    }

    /// Built-in encoding: code -> gid (Standard/Expert predefined encodings
    /// or a custom encoding including supplements). All `None` for CID fonts.
    pub fn encoding(&self) -> [Option<u16>; 256] {
        let mut enc = [None; 256];
        if self.is_cid {
            return enc;
        }
        let n = self.num_glyphs as usize;
        // SID -> gid for the standard strings (first glyph wins).
        let mut std_map = [u16::MAX; NUM_STD_STRINGS];
        for (g, &s) in self.charset.iter().enumerate() {
            if (s as usize) < NUM_STD_STRINGS && s != 0 && std_map[s as usize] == u16::MAX {
                std_map[s as usize] = g as u16;
            }
        }
        let lookup = |sid: u16| -> Option<u16> {
            if (sid as usize) < NUM_STD_STRINGS {
                Some(std_map[sid as usize]).filter(|&g| g != u16::MAX)
            } else {
                self.gid_for_sid(sid)
            }
        };
        let predefined = match self.encoding_off {
            0 => Some(&STANDARD_ENCODING_SIDS),
            1 => Some(&EXPERT_ENCODING_SIDS),
            _ => None,
        };
        if let Some(table) = predefined {
            for (code, &sid) in table.iter().enumerate() {
                if sid != 0 {
                    enc[code] = lookup(sid);
                }
            }
            return enc;
        }
        let d: &[u8] = &self.data;
        let off = self.encoding_off;
        let Some(&fmt) = d.get(off) else { return enc };
        let mut p = off + 1;
        match fmt & 0x7f {
            0 => {
                let ncodes = d.get(p).copied().unwrap_or(0) as usize;
                p += 1;
                for i in 0..ncodes {
                    let Some(&code) = d.get(p + i) else { break };
                    if i + 1 < n {
                        enc[code as usize] = Some(i as u16 + 1);
                    }
                }
                p += ncodes;
            }
            1 => {
                let nranges = d.get(p).copied().unwrap_or(0) as usize;
                p += 1;
                let mut gid = 1usize;
                for _ in 0..nranges {
                    let (Some(&first), Some(&nleft)) = (d.get(p), d.get(p + 1)) else { break };
                    p += 2;
                    for k in 0..=nleft as usize {
                        let code = first as usize + k;
                        if code < 256 && gid < n {
                            enc[code] = Some(gid as u16);
                        }
                        gid += 1;
                    }
                }
            }
            _ => return enc,
        }
        if fmt & 0x80 != 0 {
            let nsups = d.get(p).copied().unwrap_or(0) as usize;
            p += 1;
            for i in 0..nsups {
                let q = p + 3 * i;
                let (Some(&code), Some(sid)) = (d.get(q), rd_u16(d, q + 1)) else { break };
                if let Some(g) = lookup(sid) {
                    enc[code as usize] = Some(g);
                }
            }
        }
        enc
    }

    fn private_for(&self, gid: u16) -> Private {
        let fd = self.fd_select.get(gid as usize).copied().unwrap_or(0) as usize;
        self.privates.get(fd).or(self.privates.first()).copied().unwrap_or_default()
    }

    /// Advance width in glyph space, from the charstring's width operand or
    /// the (per-FD) defaultWidthX.
    pub fn advance_width(&self, gid: u16) -> Option<f32> {
        if gid >= self.num_glyphs || self.charstring_type != 2 {
            return None;
        }
        let mut sink = NullSink;
        let mut t = T2::new(self, &mut sink, true);
        let _ = t.glyph(gid, 0.0, 0.0);
        let p = self.private_for(gid);
        let w = t.width.unwrap_or(p.default_width);
        let w = match p.xform {
            Some(m) => w * m[0],
            None => w,
        };
        w.is_finite().then_some(w)
    }

    /// Interprets the glyph's Type 2 charstring, sending the outline (glyph
    /// space, before the FontMatrix) to `sink`. Every contour is closed.
    /// Returns `false` if the glyph does not exist or its charstring is
    /// malformed (the sink may then have received a partial outline).
    pub fn glyph_outline(&self, gid: u16, sink: &mut dyn OutlineSink) -> bool {
        if gid >= self.num_glyphs || self.charstring_type != 2 {
            return false;
        }
        let mut t = T2::new(self, sink, false);
        let ok = t.glyph(gid, 0.0, 0.0).is_ok();
        t.close_contour();
        ok
    }
}

// ---------------------------------------------------------------------------
// Type 2 charstring interpreter
// ---------------------------------------------------------------------------

struct NullSink;

impl OutlineSink for NullSink {
    fn move_to(&mut self, _: f32, _: f32) {}
    fn line_to(&mut self, _: f32, _: f32) {}
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {}
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
    fn close(&mut self) {}
}

const T2_MAX_STACK: usize = 48;
const MAX_SUBR_DEPTH: u32 = 10;
/// Upper bound on bytes interpreted per glyph (guards against subroutine
/// fan-out bombs).
const OP_BUDGET: u32 = 1 << 20;

enum Flow {
    Return,
    End,
}

/// Interpretation failure (malformed charstring).
struct Bad;

type R<T> = Result<T, Bad>;

struct T2<'a, 's> {
    font: &'a CffFont,
    sink: &'s mut dyn OutlineSink,
    width_only: bool,
    stack: [f32; T2_MAX_STACK],
    sp: usize,
    x: f32,
    y: f32,
    ox: f32,
    oy: f32,
    xform: Option<[f32; 6]>,
    local: Index,
    lbias: i32,
    nominal: f32,
    default_w: f32,
    nstems: usize,
    width_seen: bool,
    width: Option<f32>,
    open: bool,
    seac_ok: bool,
    trans: [f32; 32],
    budget: u32,
    seed: u32,
    /// Notes what the glyph uses, for subsetting.
    uses: Option<&'s mut subset::Uses>,
}

impl<'a, 's> T2<'a, 's> {
    fn new(font: &'a CffFont, sink: &'s mut dyn OutlineSink, width_only: bool) -> Self {
        T2 {
            font,
            sink,
            width_only,
            stack: [0.0; T2_MAX_STACK],
            sp: 0,
            x: 0.0,
            y: 0.0,
            ox: 0.0,
            oy: 0.0,
            xform: None,
            local: Index::default(),
            lbias: 107,
            nominal: 0.0,
            default_w: 0.0,
            nstems: 0,
            width_seen: false,
            width: None,
            open: false,
            seac_ok: true,
            trans: [0.0; 32],
            budget: OP_BUDGET,
            seed: 0x2545_f491,
            uses: None,
        }
    }

    /// Runs the charstring of `gid` with its origin moved to `(ox, oy)`.
    fn glyph(&mut self, gid: u16, ox: f32, oy: f32) -> R<()> {
        let font = self.font;
        let cs = font.charstrings.get(&font.data, gid as u32).ok_or(Bad)?;
        let p = font.private_for(gid);
        self.local = p.subrs;
        self.lbias = p.bias;
        self.nominal = p.nominal_width;
        self.default_w = p.default_width;
        self.xform = p.xform;
        self.ox = ox;
        self.oy = oy;
        self.sp = 0;
        self.x = 0.0;
        self.y = 0.0;
        self.nstems = 0;
        self.width_seen = false;
        self.run(cs, 0).map(|_| ())
    }

    // -- stack ------------------------------------------------------------

    fn push(&mut self, v: f32) -> R<()> {
        if self.sp >= T2_MAX_STACK {
            return Err(Bad);
        }
        self.stack[self.sp] = v;
        self.sp += 1;
        Ok(())
    }

    fn pop(&mut self) -> R<f32> {
        if self.sp == 0 {
            return Err(Bad);
        }
        self.sp -= 1;
        Ok(self.stack[self.sp])
    }

    fn arg(&self, i: usize) -> R<f32> {
        if i < self.sp {
            Ok(self.stack[i])
        } else {
            Err(Bad)
        }
    }

    /// Handles the optional leading width argument of the first
    /// stack-clearing operator; returns the index of the first real argument.
    fn width_arg(&mut self, has_extra: bool) -> usize {
        if self.width_seen {
            return 0;
        }
        self.width_seen = true;
        if has_extra && self.sp > 0 {
            self.width = Some(self.nominal + self.stack[0]);
            1
        } else {
            self.width = Some(self.default_w);
            0
        }
    }

    fn stems(&mut self) {
        let b = self.width_arg(self.sp % 2 == 1);
        self.nstems = self.nstems.saturating_add((self.sp - b) / 2);
    }

    // -- path output ------------------------------------------------------

    fn tf(&self, x: f32, y: f32) -> R<(f32, f32)> {
        let (x, y) = (x + self.ox, y + self.oy);
        let (x, y) = match self.xform {
            Some(m) => (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]),
            None => (x, y),
        };
        if x.is_finite() && y.is_finite() {
            Ok((x, y))
        } else {
            Err(Bad)
        }
    }

    fn close_contour(&mut self) {
        if self.open {
            self.sink.close();
            self.open = false;
        }
    }

    fn move_to(&mut self, x: f32, y: f32) {
        self.close_contour();
        self.x = x;
        self.y = y;
    }

    fn ensure_open(&mut self) -> R<()> {
        if !self.open {
            let (x, y) = self.tf(self.x, self.y)?;
            self.sink.move_to(x, y);
            self.open = true;
        }
        Ok(())
    }

    fn line_to(&mut self, x: f32, y: f32) -> R<()> {
        self.ensure_open()?;
        let (px, py) = self.tf(x, y)?;
        self.sink.line_to(px, py);
        self.x = x;
        self.y = y;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) -> R<()> {
        self.ensure_open()?;
        let (a, b) = self.tf(x1, y1)?;
        let (c, d) = self.tf(x2, y2)?;
        let (e, f) = self.tf(x, y)?;
        self.sink.curve_to(a, b, c, d, e, f);
        self.x = x;
        self.y = y;
        Ok(())
    }

    /// Relative curve from the current point.
    fn rcurve(&mut self, d: [f32; 6]) -> R<()> {
        let (x1, y1) = (self.x + d[0], self.y + d[1]);
        let (x2, y2) = (x1 + d[2], y1 + d[3]);
        self.curve_to(x1, y1, x2, y2, x2 + d[4], y2 + d[5])
    }

    fn args6(&self, k: usize) -> [f32; 6] {
        let s = &self.stack;
        [s[k], s[k + 1], s[k + 2], s[k + 3], s[k + 4], s[k + 5]]
    }

    // -- interpreter ------------------------------------------------------

    fn run(&mut self, cs: &'a [u8], depth: u32) -> R<Flow> {
        let mut i = 0usize;
        while i < cs.len() {
            if self.budget == 0 {
                return Err(Bad);
            }
            self.budget -= 1;
            let b0 = cs[i];
            match b0 {
                28 => {
                    let b = cs.get(i + 1..i + 3).ok_or(Bad)?;
                    self.push(i16::from_be_bytes([b[0], b[1]]) as f32)?;
                    i += 3;
                    continue;
                }
                32..=246 => {
                    self.push(b0 as f32 - 139.0)?;
                    i += 1;
                    continue;
                }
                247..=254 => {
                    let b1 = *cs.get(i + 1).ok_or(Bad)? as f32;
                    let v = if b0 <= 250 {
                        (b0 as f32 - 247.0) * 256.0 + b1 + 108.0
                    } else {
                        -(b0 as f32 - 251.0) * 256.0 - b1 - 108.0
                    };
                    self.push(v)?;
                    i += 2;
                    continue;
                }
                255 => {
                    let b = cs.get(i + 1..i + 5).ok_or(Bad)?;
                    self.push(i32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f32 / 65536.0)?;
                    i += 5;
                    continue;
                }
                _ => {}
            }
            i += 1;
            match b0 {
                // hstem, vstem, hstemhm, vstemhm
                1 | 3 | 18 | 23 => {
                    self.stems();
                    self.sp = 0;
                }
                // hintmask, cntrmask: optional implicit vstem, then mask bytes
                19 | 20 => {
                    self.stems();
                    self.sp = 0;
                    i = i.saturating_add(self.nstems.div_ceil(8));
                }
                // rmoveto
                21 => {
                    let b = self.width_arg(self.sp > 2);
                    if !self.width_only {
                        let (dx, dy) = (self.arg(b)?, self.arg(b + 1)?);
                        self.move_to(self.x + dx, self.y + dy);
                    }
                    self.sp = 0;
                }
                // hmoveto, vmoveto
                22 | 4 => {
                    let b = self.width_arg(self.sp > 1);
                    if !self.width_only {
                        let d = self.arg(b)?;
                        if b0 == 22 {
                            self.move_to(self.x + d, self.y);
                        } else {
                            self.move_to(self.x, self.y + d);
                        }
                    }
                    self.sp = 0;
                }
                // rlineto
                5 => {
                    let mut k = 0;
                    while k + 1 < self.sp {
                        self.line_to(self.x + self.stack[k], self.y + self.stack[k + 1])?;
                        k += 2;
                    }
                    self.sp = 0;
                }
                // hlineto, vlineto
                6 | 7 => {
                    let mut horiz = b0 == 6;
                    for k in 0..self.sp {
                        let v = self.stack[k];
                        if horiz {
                            self.line_to(self.x + v, self.y)?;
                        } else {
                            self.line_to(self.x, self.y + v)?;
                        }
                        horiz = !horiz;
                    }
                    self.sp = 0;
                }
                // rrcurveto
                8 => {
                    let mut k = 0;
                    while k + 6 <= self.sp {
                        self.rcurve(self.args6(k))?;
                        k += 6;
                    }
                    self.sp = 0;
                }
                // callsubr, callgsubr
                10 | 29 => {
                    let n = self.pop()?;
                    if depth >= MAX_SUBR_DEPTH || !n.is_finite() {
                        return Err(Bad);
                    }
                    let font = self.font;
                    let (index, bias) = if b0 == 10 { (self.local, self.lbias) } else { (font.gsubrs, font.gbias) };
                    let idx = n as i64 + bias as i64;
                    if idx < 0 || idx > u32::MAX as i64 {
                        return Err(Bad);
                    }
                    let subr = index.get(&font.data, idx as u32).ok_or(Bad)?;
                    if let Some(u) = &mut self.uses {
                        u.subr(b0 == 10, idx as u32);
                    }
                    if let Flow::End = self.run(subr, depth + 1)? {
                        return Ok(Flow::End);
                    }
                }
                // return
                11 => return Ok(Flow::Return),
                // endchar
                14 => {
                    let b = self.width_arg(self.sp == 1 || self.sp == 5);
                    if self.sp >= b + 4 {
                        if let Some(u) = &mut self.uses {
                            u.seac = true;
                        }
                    }
                    if !self.width_only && self.sp >= b + 4 && self.seac_ok {
                        let a = [self.stack[b], self.stack[b + 1], self.stack[b + 2], self.stack[b + 3]];
                        self.seac(a)?;
                    }
                    self.close_contour();
                    return Ok(Flow::End);
                }
                // rcurveline
                24 => {
                    let n = self.sp;
                    let mut k = 0;
                    while n >= 2 && k + 6 <= n - 2 {
                        self.rcurve(self.args6(k))?;
                        k += 6;
                    }
                    if k + 2 <= n {
                        self.line_to(self.x + self.stack[k], self.y + self.stack[k + 1])?;
                    }
                    self.sp = 0;
                }
                // rlinecurve
                25 => {
                    let n = self.sp;
                    let mut k = 0;
                    while n - k > 6 && k + 2 <= n {
                        self.line_to(self.x + self.stack[k], self.y + self.stack[k + 1])?;
                        k += 2;
                    }
                    if k + 6 <= n {
                        self.rcurve(self.args6(k))?;
                    }
                    self.sp = 0;
                }
                // vvcurveto
                26 => {
                    let n = self.sp;
                    let mut k = n % 2;
                    let mut dx1 = if k == 1 { self.stack[0] } else { 0.0 };
                    while k + 4 <= n {
                        let s = &self.stack;
                        let d = [dx1, s[k], s[k + 1], s[k + 2], 0.0, s[k + 3]];
                        self.rcurve(d)?;
                        dx1 = 0.0;
                        k += 4;
                    }
                    self.sp = 0;
                }
                // hhcurveto
                27 => {
                    let n = self.sp;
                    let mut k = n % 2;
                    let mut dy1 = if k == 1 { self.stack[0] } else { 0.0 };
                    while k + 4 <= n {
                        let s = &self.stack;
                        let d = [s[k], dy1, s[k + 1], s[k + 2], s[k + 3], 0.0];
                        self.rcurve(d)?;
                        dy1 = 0.0;
                        k += 4;
                    }
                    self.sp = 0;
                }
                // vhcurveto, hvcurveto
                30 | 31 => {
                    let n = self.sp;
                    let mut horiz = b0 == 31;
                    let mut k = 0;
                    while k + 4 <= n {
                        let s = &self.stack;
                        let extra = if n - k == 5 { s[k + 4] } else { 0.0 };
                        let d = if horiz {
                            [s[k], 0.0, s[k + 1], s[k + 2], extra, s[k + 3]]
                        } else {
                            [0.0, s[k], s[k + 1], s[k + 2], s[k + 3], extra]
                        };
                        self.rcurve(d)?;
                        horiz = !horiz;
                        k += 4;
                    }
                    self.sp = 0;
                }
                12 => {
                    let b1 = *cs.get(i).ok_or(Bad)?;
                    i += 1;
                    self.escape(b1)?;
                }
                // reserved operators
                _ => self.sp = 0,
            }
            if self.width_only && self.width_seen {
                return Ok(Flow::End);
            }
        }
        Ok(Flow::Return)
    }

    fn escape(&mut self, op: u8) -> R<()> {
        match op {
            // and, or
            3 | 4 => {
                let b = self.pop()?;
                let a = self.pop()?;
                let r = if op == 3 { a != 0.0 && b != 0.0 } else { a != 0.0 || b != 0.0 };
                self.push(r as u8 as f32)?;
            }
            // not
            5 => {
                let a = self.pop()?;
                self.push((a == 0.0) as u8 as f32)?;
            }
            // abs, neg, sqrt
            9 | 14 | 26 => {
                let a = self.pop()?;
                self.push(match op {
                    9 => a.abs(),
                    14 => -a,
                    _ => a.max(0.0).sqrt(),
                })?;
            }
            // add, sub, div, mul, eq
            10 | 11 | 12 | 24 | 15 => {
                let b = self.pop()?;
                let a = self.pop()?;
                self.push(match op {
                    10 => a + b,
                    11 => a - b,
                    12 => {
                        if b == 0.0 {
                            0.0
                        } else {
                            a / b
                        }
                    }
                    24 => a * b,
                    _ => (a == b) as u8 as f32,
                })?;
            }
            // drop
            18 => {
                self.pop()?;
            }
            // put
            20 => {
                let i = self.pop()?;
                let v = self.pop()?;
                if i >= 0.0 && (i as usize) < self.trans.len() {
                    self.trans[i as usize] = v;
                }
            }
            // get
            21 => {
                let i = self.pop()?;
                let v = if i >= 0.0 && (i as usize) < self.trans.len() { self.trans[i as usize] } else { 0.0 };
                self.push(v)?;
            }
            // ifelse
            22 => {
                let v2 = self.pop()?;
                let v1 = self.pop()?;
                let s2 = self.pop()?;
                let s1 = self.pop()?;
                self.push(if v1 <= v2 { s1 } else { s2 })?;
            }
            // random
            23 => {
                let mut s = self.seed;
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                self.seed = s;
                self.push(((s >> 8) as f32 + 1.0) / 16_777_216.0)?;
            }
            // dup
            27 => {
                let a = self.pop()?;
                self.push(a)?;
                self.push(a)?;
            }
            // exch
            28 => {
                let b = self.pop()?;
                let a = self.pop()?;
                self.push(b)?;
                self.push(a)?;
            }
            // index
            29 => {
                let i = self.pop()?;
                if self.sp == 0 {
                    return Err(Bad);
                }
                let v = if i < 0.0 {
                    self.stack[self.sp - 1]
                } else if (i as usize) < self.sp {
                    self.stack[self.sp - 1 - i as usize]
                } else {
                    return Err(Bad);
                };
                self.push(v)?;
            }
            // roll
            30 => {
                let j = self.pop()?;
                let n = self.pop()?;
                if !(n >= 0.0 && (n as usize) <= self.sp) || !j.is_finite() {
                    return Err(Bad);
                }
                let n = n as usize;
                if n > 0 {
                    let j = (j as i64).rem_euclid(n as i64) as usize;
                    let sp = self.sp;
                    self.stack[sp - n..sp].rotate_right(j);
                }
            }
            // hflex, flex, hflex1, flex1
            34..=37 => {
                if !self.width_only {
                    self.flex(op)?;
                }
                self.sp = 0;
            }
            // dotsection and reserved
            _ => self.sp = 0,
        }
        Ok(())
    }

    fn flex(&mut self, op: u8) -> R<()> {
        let need = match op {
            34 => 7,
            35 => 13,
            36 => 9,
            _ => 11,
        };
        if self.sp < need {
            return Err(Bad);
        }
        let a: [f32; 13] = std::array::from_fn(|k| if k < self.sp { self.stack[k] } else { 0.0 });
        let (x0, y0) = (self.x, self.y);
        let d: [f32; 12] = match op {
            // hflex: dx1 dx2 dy2 dx3 dx4 dx5 dx6
            34 => [a[0], 0.0, a[1], a[2], a[3], 0.0, a[4], 0.0, a[5], -a[2], a[6], 0.0],
            // flex: dx1 dy1 ... dx6 dy6 fd
            35 => [a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11]],
            // hflex1: dx1 dy1 dx2 dy2 dx3 dx4 dx5 dy5 dx6
            36 => [a[0], a[1], a[2], a[3], a[4], 0.0, a[5], 0.0, a[6], a[7], a[8], -(a[1] + a[3] + a[7])],
            // flex1: dx1 dy1 dx2 dy2 dx3 dy3 dx4 dy4 dx5 dy5 d6
            _ => {
                let dx = a[0] + a[2] + a[4] + a[6] + a[8];
                let dy = a[1] + a[3] + a[5] + a[7] + a[9];
                let (dx6, dy6) = if dx.abs() > dy.abs() { (a[10], -dy) } else { (-dx, a[10]) };
                [a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], dx6, dy6]
            }
        };
        self.rcurve([d[0], d[1], d[2], d[3], d[4], d[5]])?;
        self.rcurve([d[6], d[7], d[8], d[9], d[10], d[11]])?;
        if op == 34 || op == 36 {
            // Exact return to the starting y, free of rounding drift.
            self.y = y0;
        } else if op == 37 {
            let dx = a[0] + a[2] + a[4] + a[6] + a[8];
            let dy = a[1] + a[3] + a[5] + a[7] + a[9];
            if dx.abs() > dy.abs() {
                self.y = y0;
            } else {
                self.x = x0;
            }
        }
        Ok(())
    }

    /// `endchar` with accent arguments: StandardEncoding base and accent
    /// glyphs, the accent offset by (adx, ady).
    fn seac(&mut self, a: [f32; 4]) -> R<()> {
        let font = self.font;
        let code = |v: f32| (v >= 0.0 && v <= 255.0).then_some(v as u8);
        let base = code(a[2]).and_then(|c| font.gid_for_std_code(c));
        let accent = code(a[3]).and_then(|c| font.gid_for_std_code(c));
        let (Some(base), Some(accent)) = (base, accent) else { return Err(Bad) };
        self.close_contour();
        let (ox, oy) = (self.ox, self.oy);
        let width = self.width;
        self.seac_ok = false;
        let r1 = self.glyph(base, ox, oy);
        self.close_contour();
        let r2 = self.glyph(accent, ox + a[0], oy + a[1]);
        self.close_contour();
        self.width = width;
        self.width_seen = true;
        r1.and(r2)
    }
}
