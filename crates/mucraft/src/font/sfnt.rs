//! SFNT container parser: TrueType (`glyf`) and OpenType-CFF fonts, plus
//! TrueType Collections.
//!
//! Written from the OpenType / TrueType specifications.
//!
//! Design notes:
//! * The table directory is read once in [`SfntFont::parse`]; everything else
//!   is read on demand straight from the shared byte buffer.
//! * Every read is bounds checked. Fonts embedded in PDF files are routinely
//!   subsetted or damaged, so malformed data degrades to "missing"
//!   (`None` / `false`) rather than to errors, and missing tables get sane
//!   defaults. Only an unrecognisable table directory makes `parse` fail.
//! * State computed lazily (loca layout, `post` string offsets, name→glyph
//!   map) lives in `OnceLock`s, so a font can be shared across threads.

use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;

use super::data::FontData;
use super::outline::OutlineSink;

/// Error returned when a font cannot be parsed at all.
#[derive(Debug, Clone)]
pub struct FontError(pub String);

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "font error: {}", self.0)
    }
}

impl std::error::Error for FontError {}

fn err(msg: &str) -> FontError {
    FontError(msg.to_string())
}

// ---------------------------------------------------------------------------
// Bounds-checked big-endian readers
// ---------------------------------------------------------------------------

#[inline]
fn rd_u8(d: &[u8], o: usize) -> Option<u8> {
    d.get(o).copied()
}

#[inline]
fn rd_u16(d: &[u8], o: usize) -> Option<u16> {
    let b = d.get(o..o.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

#[inline]
fn rd_i16(d: &[u8], o: usize) -> Option<i16> {
    rd_u16(d, o).map(|v| v as i16)
}

#[inline]
fn rd_u32(d: &[u8], o: usize) -> Option<u32> {
    let b = d.get(o..o.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

#[inline]
fn f2dot14(v: i16) -> f32 {
    v as f32 / 16384.0
}

// ---------------------------------------------------------------------------
// Font structure
// ---------------------------------------------------------------------------

type Tag = [u8; 4];

#[derive(Clone, Copy, Debug)]
struct TableRec {
    tag: Tag,
    off: usize,
    len: usize,
}

/// Location of a table inside the font data (already clamped to EOF).
#[derive(Clone, Copy, Debug)]
struct Span {
    off: usize,
    len: usize,
}

#[derive(Clone, Copy, Debug)]
struct CmapSub {
    platform: u16,
    encoding: u16,
    format: u16,
    /// Offset of the subtable from the start of the `cmap` table.
    off: usize,
    /// Whether the search keys are ordered (binary search is valid).
    sorted: bool,
}

/// Resolved `loca` layout.
#[derive(Clone, Copy, Debug)]
struct LocaInfo {
    long: bool,
    /// Number of glyphs addressable through `loca` (validated entries - 1).
    glyphs: u32,
}

/// A parsed SFNT font (TrueType, OpenType-CFF, or one face of a collection).
pub struct SfntFont {
    data: FontData,
    tables: Vec<TableRec>,
    hmtx: Option<Span>,
    loca: Option<Span>,
    glyf: Option<Span>,
    cmap: Option<Span>,
    post: Option<Span>,
    name: Option<Span>,
    cff: Option<Span>,
    units_per_em: u16,
    bbox: [i16; 4],
    ascender: i16,
    descender: i16,
    /// `maxp.numGlyphs` when present and non-zero.
    maxp_glyphs: Option<u16>,
    /// `head.indexToLocFormat` (-1 when `head` is missing).
    loc_format: i16,
    /// Usable number of long horizontal metrics in `hmtx`.
    num_hmetrics: usize,
    cmaps: Vec<CmapSub>,
    /// Indices into `cmaps` of Unicode subtables, best first.
    unicode_cmaps: Vec<usize>,
    loca_info: OnceLock<LocaInfo>,
    /// What of the changes in `GDEF` counts, for a font that was variable.
    pub regions: Vec<f32>,
    post_strings: OnceLock<Vec<(u32, u8)>>,
    name_map: OnceLock<HashMap<String, u16>>,
}

impl fmt::Debug for SfntFont {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SfntFont")
            .field("bytes", &self.data.len())
            .field("tables", &self.tables.len())
            .field("units_per_em", &self.units_per_em)
            .field("has_glyf", &self.has_glyf())
            .field("has_cff", &self.cff.is_some())
            .finish()
    }
}

fn find_table(tables: &[TableRec], tag: &Tag) -> Option<Span> {
    tables.iter().find(|t| &t.tag == tag).map(|t| Span { off: t.off, len: t.len })
}

/// Unicode cmap preference order for [`SfntFont::lookup_unicode`].
const UNICODE_CMAP_PREFS: [(u16, u16); 8] =
    [(3, 10), (0, 6), (0, 4), (3, 1), (0, 3), (0, 2), (0, 1), (0, 0)];

fn cmap_format_supported(format: u16) -> bool {
    matches!(format, 0 | 2 | 4 | 6 | 10 | 12 | 13)
}

impl SfntFont {
    /// Accepts TrueType ('\0\1\0\0', 'true'), OpenType-CFF ('OTTO') and
    /// TrueType Collections ('ttcf', pick `index`).
    pub fn parse(data: FontData, index: u32) -> Result<SfntFont, FontError> {
        let d: &[u8] = &data;
        let magic = d.get(0..4).ok_or_else(|| err("file too short"))?;
        let dir = if magic == b"ttcf" {
            let n = rd_u32(d, 8).ok_or_else(|| err("truncated collection header"))?;
            if index >= n {
                return Err(err("font index out of range"));
            }
            rd_u32(d, 12 + 4 * index as usize).ok_or_else(|| err("truncated collection header"))? as usize
        } else if index != 0 {
            return Err(err("font index out of range"));
        } else {
            0
        };

        let version = rd_u32(d, dir).ok_or_else(|| err("truncated table directory"))?;
        let num_tables = rd_u16(d, dir + 4).ok_or_else(|| err("truncated table directory"))? as usize;
        let mut tables = Vec::with_capacity(num_tables.min(64));
        for i in 0..num_tables {
            let r = dir + 12 + 16 * i;
            let Some(rec) = d.get(r..r + 16) else { break };
            let tag = [rec[0], rec[1], rec[2], rec[3]];
            let off = u32::from_be_bytes([rec[8], rec[9], rec[10], rec[11]]) as usize;
            let len = u32::from_be_bytes([rec[12], rec[13], rec[14], rec[15]]) as usize;
            // Checksums are ignored; offsets past EOF drop the table, lengths
            // past EOF are clamped.
            if off >= d.len() || len == 0 {
                continue;
            }
            tables.push(TableRec { tag, off, len: len.min(d.len() - off) });
        }
        if tables.is_empty() {
            return Err(err("no usable tables"));
        }
        let known_version = matches!(&version.to_be_bytes(), b"\0\x01\0\0" | b"true" | b"OTTO" | b"typ1");
        if !known_version
            && !tables
                .iter()
                .any(|t| matches!(&t.tag, b"head" | b"glyf" | b"loca" | b"CFF " | b"cmap" | b"maxp"))
        {
            return Err(err("not an sfnt font"));
        }

        let slice = |s: Option<Span>| s.and_then(|s| d.get(s.off..s.off + s.len));
        let head_d = slice(find_table(&tables, b"head"));
        let maxp_d = slice(find_table(&tables, b"maxp"));
        let hhea_d = slice(find_table(&tables, b"hhea"));
        let os2_d = slice(find_table(&tables, b"OS/2"));
        let hmtx = find_table(&tables, b"hmtx");
        let cmap = find_table(&tables, b"cmap");

        let units_per_em = head_d
            .and_then(|h| rd_u16(h, 18))
            .filter(|u| (16..=16384).contains(u))
            .unwrap_or(1000);
        let head_bbox =
            head_d.and_then(|h| Some([rd_i16(h, 36)?, rd_i16(h, 38)?, rd_i16(h, 40)?, rd_i16(h, 42)?]));
        let loc_format = head_d.and_then(|h| rd_i16(h, 50)).unwrap_or(-1);
        let maxp_glyphs = maxp_d.and_then(|m| rd_u16(m, 4)).filter(|&n| n > 0);

        // Vertical metrics: hhea, then OS/2 typo, then OS/2 win, then bbox.
        let nonzero = |&(a, d): &(i16, i16)| a != 0 || d != 0;
        let hhea_ad = hhea_d.and_then(|h| Some((rd_i16(h, 4)?, rd_i16(h, 6)?))).filter(nonzero);
        let typo_ad = os2_d.and_then(|o| Some((rd_i16(o, 68)?, rd_i16(o, 70)?))).filter(nonzero);
        let win_ad = os2_d
            .and_then(|o| {
                let a = rd_u16(o, 74)?.min(i16::MAX as u16) as i16;
                let d = rd_u16(o, 76)?.min(i16::MAX as u16) as i16;
                Some((a, -d))
            })
            .filter(nonzero);
        let bbox_ad = head_bbox.map(|b| (b[3], b[1])).filter(nonzero);
        let upem = units_per_em as i32;
        let (ascender, descender) = hhea_ad.or(typo_ad).or(win_ad).or(bbox_ad).unwrap_or((
            (upem * 4 / 5) as i16,
            (-upem / 5) as i16,
        ));
        let descender = if descender > 0 { descender.saturating_neg() } else { descender };
        let bbox = head_bbox.unwrap_or([0, descender, units_per_em as i16, ascender]);

        // Number of long metrics, clamped to what hmtx holds. When hhea is
        // missing, derive it from the hmtx size (4*k + 2*(n-k) bytes).
        let hmtx_len = hmtx.map_or(0, |s| s.len);
        let by_len = hmtx_len / 4;
        let num_hmetrics = match hhea_d.and_then(|h| rd_u16(h, 34)).filter(|&v| v > 0) {
            Some(v) => (v as usize).min(by_len),
            None => match maxp_glyphs {
                Some(n) => {
                    let n = n as usize;
                    let k = (hmtx_len / 2).saturating_sub(n);
                    if (1..=n).contains(&k) && k <= by_len {
                        k
                    } else {
                        by_len.min(n)
                    }
                }
                None => by_len,
            },
        };

        let mut cmaps = Vec::new();
        if let Some(cd) = slice(cmap) {
            let n = rd_u16(cd, 2).unwrap_or(0) as usize;
            for i in 0..n {
                let r = 4 + 8 * i;
                let (Some(platform), Some(encoding), Some(off)) =
                    (rd_u16(cd, r), rd_u16(cd, r + 2), rd_u32(cd, r + 4))
                else {
                    break;
                };
                let off = off as usize;
                let Some(format) = rd_u16(cd, off) else { continue };
                let sorted = cmap_sorted(cd, off, format);
                cmaps.push(CmapSub { platform, encoding, format, off, sorted });
            }
        }
        let mut unicode_cmaps: Vec<usize> = Vec::new();
        for &(p, e) in &UNICODE_CMAP_PREFS {
            for (i, s) in cmaps.iter().enumerate() {
                if s.platform == p
                    && s.encoding == e
                    && cmap_format_supported(s.format)
                    && !unicode_cmaps.iter().any(|&j| cmaps[j].off == s.off)
                {
                    unicode_cmaps.push(i);
                }
            }
        }

        let loca = find_table(&tables, b"loca");
        let glyf = find_table(&tables, b"glyf");
        let post = find_table(&tables, b"post");
        let name = find_table(&tables, b"name");
        let cff = find_table(&tables, b"CFF ");

        Ok(SfntFont {
            data,
            tables,
            hmtx,
            loca,
            glyf,
            cmap,
            post,
            name,
            cff,
            units_per_em,
            bbox,
            ascender,
            descender,
            maxp_glyphs,
            loc_format,
            num_hmetrics,
            cmaps,
            unicode_cmaps,
            loca_info: OnceLock::new(),
            regions: Vec::new(),
            post_strings: OnceLock::new(),
            name_map: OnceLock::new(),
        })
    }

    #[inline]
    fn span(&self, s: Option<Span>) -> Option<&[u8]> {
        let s = s?;
        self.data.get(s.off..s.off + s.len)
    }

    /// The `CFF ` table, sharing the font's bytes.
    pub fn cff_data(&self) -> Option<FontData> {
        let s = self.cff?;
        self.data.part(s.off..s.off + s.len)
    }

    /// Raw bytes of an arbitrary table (clamped to the end of the file).
    pub fn table(&self, tag: &[u8; 4]) -> Option<&[u8]> {
        self.span(find_table(&self.tables, tag))
    }

    pub fn units_per_em(&self) -> u16 {
        self.units_per_em
    }

    /// Number of glyphs: `maxp.numGlyphs`, raised to what `loca` addresses
    /// when the latter is larger (broken subsets).
    pub fn num_glyphs(&self) -> u16 {
        let m = self.maxp_glyphs.unwrap_or(0);
        if self.has_glyf() {
            m.max(self.loca_info().glyphs.min(u16::MAX as u32) as u16)
        } else {
            m
        }
    }

    /// Font bounding box `[xMin, yMin, xMax, yMax]` in font units.
    pub fn bbox(&self) -> [i16; 4] {
        self.bbox
    }

    pub fn ascender(&self) -> i16 {
        self.ascender
    }

    pub fn descender(&self) -> i16 {
        self.descender
    }

    /// True when the font has TrueType outlines (`glyf` + `loca`).
    pub fn has_glyf(&self) -> bool {
        self.glyf.is_some() && self.loca.is_some()
    }

    /// Raw 'CFF ' table bytes for OpenType-CFF fonts (outlines then come
    /// from the CFF parser).
    pub fn cff_table(&self) -> Option<&[u8]> {
        self.span(self.cff)
    }

    /// Advance width from `hmtx`; glyphs past `numberOfHMetrics` share the
    /// last advance.
    pub fn advance_width(&self, gid: u16) -> Option<u16> {
        let n = self.num_glyphs();
        if n > 0 && gid >= n {
            return None;
        }
        let h = self.span(self.hmtx)?;
        if self.num_hmetrics == 0 {
            return None;
        }
        let i = (gid as usize).min(self.num_hmetrics - 1);
        rd_u16(h, 4 * i)
    }

    // -----------------------------------------------------------------------
    // loca / glyf
    // -----------------------------------------------------------------------

    fn loca_info(&self) -> LocaInfo {
        *self.loca_info.get_or_init(|| self.resolve_loca())
    }

    /// Picks the loca entry size, cross-checking `head.indexToLocFormat`
    /// against the table contents (offsets must be monotonic and inside the
    /// glyph data), and counts the usable entries.
    fn resolve_loca(&self) -> LocaInfo {
        let none = LocaInfo { long: false, glyphs: 0 };
        let (Some(ld), Some(glyf)) = (self.span(self.loca), self.glyf) else { return none };
        let glyf_avail = self.data.len() - glyf.off;
        let count = |long: bool| -> u32 {
            let esz = if long { 4 } else { 2 };
            let entries = (ld.len() / esz).min(65536);
            let mut prev = 0usize;
            let mut valid = 0usize;
            for i in 0..entries {
                let v = if long {
                    rd_u32(ld, 4 * i).map(|v| v as usize)
                } else {
                    rd_u16(ld, 2 * i).map(|v| v as usize * 2)
                };
                match v {
                    Some(v) if v >= prev && v <= glyf_avail => {
                        prev = v;
                        valid = i + 1;
                    }
                    _ => break,
                }
            }
            valid.saturating_sub(1) as u32
        };
        let want = self.maxp_glyphs.unwrap_or(0) as u32;
        let pref_long = match self.loc_format {
            0 => false,
            1 => true,
            _ => want > 0 && ld.len() >= (want as usize + 1) * 4,
        };
        // Score an interpretation by how many of the first glyph records
        // look like real glyph headers.
        let plausible = |long: bool, n: u32| -> i32 {
            let glyf_data = &self.data[glyf.off..];
            let mut score = 0i32;
            for g in 0..(n as usize).min(64) {
                let (o1, o2) = if long {
                    (rd_u32(ld, 4 * g).map(|v| v as usize), rd_u32(ld, 4 * g + 4).map(|v| v as usize))
                } else {
                    (rd_u16(ld, 2 * g).map(|v| v as usize * 2), rd_u16(ld, 2 * g + 2).map(|v| v as usize * 2))
                };
                let (Some(o1), Some(o2)) = (o1, o2) else { break };
                if o2 <= o1 {
                    continue;
                }
                let ok = match (rd_i16(glyf_data, o1), rd_i16(glyf_data, o1 + 2), rd_i16(glyf_data, o1 + 4), rd_i16(glyf_data, o1 + 6), rd_i16(glyf_data, o1 + 8)) {
                    (Some(nc), Some(x0), Some(y0), Some(x1), Some(y1)) => (-1..2000).contains(&nc) && x0 <= x1 && y0 <= y1 && o2 - o1 >= 10,
                    _ => false,
                };
                score += if ok { 1 } else { -1 };
            }
            score
        };
        let a = count(pref_long);
        let b = count(!pref_long);
        let (pa, pb) = (plausible(pref_long, a), plausible(!pref_long, b));
        if pb > pa || (pb == pa && b > a && (want == 0 || a < want)) {
            LocaInfo { long: !pref_long, glyphs: b }
        } else {
            LocaInfo { long: pref_long, glyphs: a }
        }
    }

    /// Raw `glyf` record of a glyph; `None` for empty or unaddressable glyphs.
    fn glyph_data(&self, gid: u16) -> Option<&[u8]> {
        let glyf = self.glyf?;
        let ld = self.span(self.loca)?;
        let info = self.loca_info();
        if gid as u32 >= info.glyphs {
            return None;
        }
        let g = gid as usize;
        let (o1, o2) = if info.long {
            (rd_u32(ld, 4 * g)? as usize, rd_u32(ld, 4 * g + 4)? as usize)
        } else {
            (rd_u16(ld, 2 * g)? as usize * 2, rd_u16(ld, 2 * g + 2)? as usize * 2)
        };
        if o2 <= o1 {
            return None;
        }
        let start = glyf.off.checked_add(o1)?;
        let end = glyf.off.checked_add(o2)?.min(self.data.len());
        self.data.get(start..end)
    }

    /// TrueType outline of a glyph (simple and composite glyphs), in font
    /// units. Returns false if the glyph is missing, empty or unreadable.
    pub fn glyph_outline(&self, gid: u16, sink: &mut dyn OutlineSink) -> bool {
        if !self.has_glyf() {
            return false;
        }
        let mut buf = GlyphBuf { pts: Vec::new(), ends: Vec::new(), components: 0 };
        if self.load_glyph(gid, 0, &mut buf).is_none() || buf.ends.is_empty() {
            return false;
        }
        emit_outline(&buf.pts, &buf.ends, sink);
        true
    }

    fn load_glyph(&self, gid: u16, depth: u32, buf: &mut GlyphBuf) -> Option<()> {
        if depth > MAX_COMPOSITE_DEPTH {
            return None;
        }
        let Some(g) = self.glyph_data(gid) else {
            return Some(()); // empty glyph
        };
        let nc = rd_i16(g, 0)?;
        if nc >= 0 {
            load_simple(g, nc as usize, buf)
        } else {
            self.load_composite(g, depth, buf)
        }
    }

    fn load_composite(&self, g: &[u8], depth: u32, buf: &mut GlyphBuf) -> Option<()> {
        let parent_start = buf.pts.len();
        let mut p = 10usize;
        loop {
            let flags = rd_u16(g, p)?;
            let gid = rd_u16(g, p + 2)?;
            p += 4;
            let xy = flags & ARGS_ARE_XY_VALUES != 0;
            let (arg1, arg2): (i32, i32) = if flags & ARG_1_AND_2_ARE_WORDS != 0 {
                let r = if xy {
                    (rd_i16(g, p)? as i32, rd_i16(g, p + 2)? as i32)
                } else {
                    (rd_u16(g, p)? as i32, rd_u16(g, p + 2)? as i32)
                };
                p += 4;
                r
            } else {
                let (b1, b2) = (rd_u8(g, p)?, rd_u8(g, p + 1)?);
                p += 2;
                if xy {
                    (b1 as i8 as i32, b2 as i8 as i32)
                } else {
                    (b1 as i32, b2 as i32)
                }
            };
            // x' = a*x + c*y, y' = b*x + d*y
            let (mut a, mut b, mut c, mut d) = (1.0f32, 0.0f32, 0.0f32, 1.0f32);
            if flags & WE_HAVE_A_SCALE != 0 {
                a = f2dot14(rd_i16(g, p)?);
                d = a;
                p += 2;
            } else if flags & WE_HAVE_AN_X_AND_Y_SCALE != 0 {
                a = f2dot14(rd_i16(g, p)?);
                d = f2dot14(rd_i16(g, p + 2)?);
                p += 4;
            } else if flags & WE_HAVE_A_TWO_BY_TWO != 0 {
                a = f2dot14(rd_i16(g, p)?);
                b = f2dot14(rd_i16(g, p + 2)?);
                c = f2dot14(rd_i16(g, p + 4)?);
                d = f2dot14(rd_i16(g, p + 6)?);
                p += 8;
            }

            buf.components += 1;
            if buf.components > MAX_COMPONENTS {
                return None;
            }
            let comp_start = buf.pts.len();
            let ends_start = buf.ends.len();
            if self.load_glyph(gid, depth + 1, buf).is_none() {
                // Broken or recursive component: drop it, keep the rest.
                buf.pts.truncate(comp_start);
                buf.ends.truncate(ends_start);
            } else {
                if (a, b, c, d) != (1.0, 0.0, 0.0, 1.0) {
                    for q in &mut buf.pts[comp_start..] {
                        let (x, y) = (q.x, q.y);
                        q.x = a * x + c * y;
                        q.y = b * x + d * y;
                    }
                }
                let (dx, dy) = if xy {
                    let (x, y) = (arg1 as f32, arg2 as f32);
                    if flags & SCALED_COMPONENT_OFFSET != 0 && flags & UNSCALED_COMPONENT_OFFSET == 0 {
                        (a * x + c * y, b * x + d * y)
                    } else {
                        (x, y)
                    }
                } else {
                    // Point matching: parent point arg1 must coincide with
                    // component point arg2.
                    let pi = parent_start + arg1 as usize;
                    let ci = comp_start + arg2 as usize;
                    match (buf.pts.get(pi), buf.pts.get(ci)) {
                        (Some(pp), Some(cp)) if pi < comp_start => (pp.x - cp.x, pp.y - cp.y),
                        _ => (0.0, 0.0),
                    }
                };
                if dx != 0.0 || dy != 0.0 {
                    for q in &mut buf.pts[comp_start..] {
                        q.x += dx;
                        q.y += dy;
                    }
                }
            }
            if flags & MORE_COMPONENTS == 0 {
                return Some(());
            }
        }
    }

    #[doc(hidden)]
    pub fn debug_glyph_header(&self, gid: u16) -> Option<(bool, [i16; 4])> {
        let g = self.glyph_data(gid)?;
        Some((rd_i16(g, 0)? < 0, [rd_i16(g, 2)?, rd_i16(g, 4)?, rd_i16(g, 6)?, rd_i16(g, 8)?]))
    }

    // -----------------------------------------------------------------------
    // cmap
    // -----------------------------------------------------------------------

    /// (platform, encoding) pairs of the cmap subtables present.
    pub fn cmap_subtables(&self) -> Vec<(u16, u16)> {
        let mut v: Vec<(u16, u16)> = Vec::with_capacity(self.cmaps.len());
        for s in &self.cmaps {
            if !v.contains(&(s.platform, s.encoding)) {
                v.push((s.platform, s.encoding));
            }
        }
        v
    }

    /// Maps a character code through the given cmap subtable. Supports
    /// formats 0, 2, 4, 6, 10, 12 and 13. Returns `None` for unmapped codes
    /// (glyph 0) and for glyph ids outside the font.
    pub fn cmap_lookup(&self, platform: u16, encoding: u16, code: u32) -> Option<u16> {
        let cd = self.span(self.cmap)?;
        self.cmaps
            .iter()
            .filter(|s| s.platform == platform && s.encoding == encoding)
            .find_map(|s| self.check_gid(cmap_sub_lookup(cd, s, code)))
    }

    /// Looks a Unicode code point up in the best Unicode cmap
    /// ((3,10), (0,6), (0,4), (3,1), then other (0,*) subtables).
    pub fn lookup_unicode(&self, cp: u32) -> Option<u16> {
        let cd = self.span(self.cmap)?;
        self.unicode_cmaps
            .iter()
            .find_map(|&i| self.check_gid(cmap_sub_lookup(cd, &self.cmaps[i], cp)))
    }

    #[inline]
    fn check_gid(&self, g: Option<u16>) -> Option<u16> {
        let g = g.filter(|&g| g != 0)?;
        let n = self.num_glyphs();
        if n > 0 && g >= n {
            None
        } else {
            Some(g)
        }
    }

    // -----------------------------------------------------------------------
    // post
    // -----------------------------------------------------------------------

    /// Offsets and lengths of the Pascal strings of a format 2 `post` table.
    fn post_strings(&self) -> &[(u32, u8)] {
        self.post_strings.get_or_init(|| {
            let mut v = Vec::new();
            let Some(p) = self.span(self.post) else { return v };
            if rd_u32(p, 0) != Some(0x0002_0000) {
                return v;
            }
            let n = rd_u16(p, 32).unwrap_or(0) as usize;
            let mut pos = 34 + 2 * n;
            while pos < p.len() {
                let len = p[pos] as usize;
                if pos + 1 + len > p.len() {
                    break;
                }
                v.push(((pos + 1) as u32, len as u8));
                pos += 1 + len;
            }
            v
        })
    }

    /// Glyph name from the `post` table (formats 1, 2 and 2.5).
    pub fn glyph_name(&self, gid: u16) -> Option<String> {
        let p = self.span(self.post)?;
        let g = gid as usize;
        let name: &[u8] = match rd_u32(p, 0)? {
            0x0001_0000 => MAC_GLYPH_NAMES.get(g)?.as_bytes(),
            0x0002_0000 => {
                let n = rd_u16(p, 32)? as usize;
                if g >= n {
                    return None;
                }
                let idx = rd_u16(p, 34 + 2 * g)? as usize;
                if idx < MAC_GLYPH_NAMES.len() {
                    MAC_GLYPH_NAMES[idx].as_bytes()
                } else {
                    let &(s, l) = self.post_strings().get(idx - MAC_GLYPH_NAMES.len())?;
                    p.get(s as usize..s as usize + l as usize)?
                }
            }
            0x0002_5000 => {
                let n = rd_u16(p, 32)? as usize;
                if g >= n {
                    return None;
                }
                let idx = g as isize + rd_u8(p, 34 + g)? as i8 as isize;
                MAC_GLYPH_NAMES.get(usize::try_from(idx).ok()?)?.as_bytes()
            }
            _ => return None,
        };
        if name.is_empty() {
            return None;
        }
        Some(name.iter().map(|&b| b as char).collect())
    }

    /// Glyph id for a `post` glyph name (first glyph wins on duplicates).
    pub fn glyph_by_name(&self, name: &str) -> Option<u16> {
        self.name_map.get_or_init(|| self.build_name_map()).get(name).copied()
    }

    fn build_name_map(&self) -> HashMap<String, u16> {
        let mut m = HashMap::new();
        let Some(p) = self.span(self.post) else { return m };
        let count = match rd_u32(p, 0) {
            Some(0x0001_0000) => MAC_GLYPH_NAMES.len(),
            Some(0x0002_0000) | Some(0x0002_5000) => rd_u16(p, 32).unwrap_or(0) as usize,
            _ => 0,
        };
        m.reserve(count);
        for g in 0..count {
            if let Some(n) = self.glyph_name(g as u16) {
                m.entry(n).or_insert(g as u16);
            }
        }
        m
    }

    // -----------------------------------------------------------------------
    // name
    // -----------------------------------------------------------------------

    /// Family name (name ID 1, falling back to the typographic family, 16).
    pub fn family_name(&self) -> Option<String> {
        self.name_string(&[1, 16])
    }

    /// PostScript name (name ID 6).
    pub fn postscript_name(&self) -> Option<String> {
        self.name_string(&[6])
    }

    fn name_string(&self, ids: &[u16]) -> Option<String> {
        let nd = self.span(self.name)?;
        let count = rd_u16(nd, 2)? as usize;
        let storage = rd_u16(nd, 4)? as usize;
        for &id in ids {
            // (score, offset, length, utf16)
            let mut cands: Vec<(u8, usize, usize, bool)> = Vec::new();
            for i in 0..count {
                let r = 6 + 12 * i;
                let Some(rec) = nd.get(r..r + 12) else { break };
                let f = |k: usize| u16::from_be_bytes([rec[k], rec[k + 1]]);
                let (pid, eid, lid, nid) = (f(0), f(2), f(4), f(6));
                if nid != id {
                    continue;
                }
                let score = match (pid, eid) {
                    (3, 1) | (3, 10) => {
                        if lid == 0x409 {
                            0
                        } else {
                            1
                        }
                    }
                    (3, 0) => 2,
                    (0, _) => 3,
                    (1, 0) => {
                        if lid == 0 {
                            4
                        } else {
                            5
                        }
                    }
                    _ => continue,
                };
                cands.push((score, storage + f(10) as usize, f(8) as usize, pid != 1));
            }
            cands.sort_by_key(|c| c.0);
            for (_, off, len, utf16) in cands {
                let Some(bytes) = nd.get(off..off + len) else { continue };
                let s: String = if utf16 {
                    let units: Vec<u16> =
                        bytes.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                    String::from_utf16_lossy(&units)
                } else {
                    bytes.iter().map(|&b| mac_roman_char(b)).collect()
                };
                let s = s.replace('\0', "");
                let s = s.trim();
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Glyph outline loading
// ---------------------------------------------------------------------------

const ON_CURVE: u8 = 0x01;
const X_SHORT: u8 = 0x02;
const Y_SHORT: u8 = 0x04;
const REPEAT_FLAG: u8 = 0x08;
const X_SAME_OR_POSITIVE: u8 = 0x10;
const Y_SAME_OR_POSITIVE: u8 = 0x20;

const ARG_1_AND_2_ARE_WORDS: u16 = 0x0001;
const ARGS_ARE_XY_VALUES: u16 = 0x0002;
const WE_HAVE_A_SCALE: u16 = 0x0008;
const MORE_COMPONENTS: u16 = 0x0020;
const WE_HAVE_AN_X_AND_Y_SCALE: u16 = 0x0040;
const WE_HAVE_A_TWO_BY_TWO: u16 = 0x0080;
const SCALED_COMPONENT_OFFSET: u16 = 0x0800;
const UNSCALED_COMPONENT_OFFSET: u16 = 0x1000;

const MAX_COMPOSITE_DEPTH: u32 = 10;
const MAX_POINTS: usize = 1 << 18;
const MAX_COMPONENTS: u32 = 2048;

#[derive(Clone, Copy, Debug)]
struct Pt {
    x: f32,
    y: f32,
    flags: u8,
}

/// Points of a glyph being assembled; `ends` holds the absolute index of the
/// last point of each contour.
struct GlyphBuf {
    pts: Vec<Pt>,
    ends: Vec<usize>,
    components: u32,
}

fn load_simple(g: &[u8], nc: usize, buf: &mut GlyphBuf) -> Option<()> {
    if nc == 0 {
        return Some(());
    }
    let ends_at = 10usize;
    let mut n_pts = 0usize;
    for i in 0..nc {
        n_pts = n_pts.max(rd_u16(g, ends_at + 2 * i)? as usize + 1);
    }
    let mut p = ends_at + 2 * nc;
    p += 2 + rd_u16(g, p)? as usize; // skip instructions
    let base = buf.pts.len();
    if base + n_pts > MAX_POINTS {
        return None;
    }
    buf.pts.reserve(n_pts);

    let mut i = 0;
    while i < n_pts {
        let flags = rd_u8(g, p)?;
        p += 1;
        buf.pts.push(Pt { x: 0.0, y: 0.0, flags });
        i += 1;
        if flags & REPEAT_FLAG != 0 {
            let r = (rd_u8(g, p)? as usize).min(n_pts - i);
            p += 1;
            for _ in 0..r {
                buf.pts.push(Pt { x: 0.0, y: 0.0, flags });
            }
            i += r;
        }
    }

    let mut v = 0i32;
    for q in &mut buf.pts[base..] {
        let f = q.flags;
        if f & X_SHORT != 0 {
            let dv = rd_u8(g, p)? as i32;
            p += 1;
            v = v.wrapping_add(if f & X_SAME_OR_POSITIVE != 0 { dv } else { -dv });
        } else if f & X_SAME_OR_POSITIVE == 0 {
            v = v.wrapping_add(rd_i16(g, p)? as i32);
            p += 2;
        }
        q.x = v as f32;
    }
    let mut v = 0i32;
    for q in &mut buf.pts[base..] {
        let f = q.flags;
        if f & Y_SHORT != 0 {
            let dv = rd_u8(g, p)? as i32;
            p += 1;
            v = v.wrapping_add(if f & Y_SAME_OR_POSITIVE != 0 { dv } else { -dv });
        } else if f & Y_SAME_OR_POSITIVE == 0 {
            v = v.wrapping_add(rd_i16(g, p)? as i32);
            p += 2;
        }
        q.y = v as f32;
    }

    // Contours whose end does not advance are skipped.
    let mut prev_end: isize = -1;
    for i in 0..nc {
        let e = rd_u16(g, ends_at + 2 * i)? as isize;
        if e > prev_end {
            buf.ends.push(base + e as usize);
            prev_end = e;
        }
    }
    Some(())
}

fn emit_outline(pts: &[Pt], ends: &[usize], sink: &mut dyn OutlineSink) {
    let mut start = 0usize;
    for &e in ends {
        if e < start || e >= pts.len() {
            continue;
        }
        emit_contour(&pts[start..=e], sink);
        start = e + 1;
    }
}

/// Emits one quadratic contour, inserting the implied on-curve midpoints
/// between consecutive off-curve points.
fn emit_contour(c: &[Pt], sink: &mut dyn OutlineSink) {
    let (Some(&first), Some(&last)) = (c.first(), c.last()) else { return };
    let on = |p: &Pt| p.flags & ON_CURVE != 0;
    let (sx, sy, rest) = if on(&first) {
        (first.x, first.y, &c[1..])
    } else if on(&last) {
        (last.x, last.y, &c[..c.len() - 1])
    } else {
        ((first.x + last.x) * 0.5, (first.y + last.y) * 0.5, c)
    };
    sink.move_to(sx, sy);
    let mut ctrl: Option<(f32, f32)> = None;
    for p in rest {
        if on(p) {
            match ctrl.take() {
                Some((cx, cy)) => sink.quad_to(cx, cy, p.x, p.y),
                None => sink.line_to(p.x, p.y),
            }
        } else {
            if let Some((cx, cy)) = ctrl {
                sink.quad_to(cx, cy, (cx + p.x) * 0.5, (cy + p.y) * 0.5);
            }
            ctrl = Some((p.x, p.y));
        }
    }
    if let Some((cx, cy)) = ctrl {
        sink.quad_to(cx, cy, sx, sy);
    }
    sink.close();
}

// ---------------------------------------------------------------------------
// cmap subtables
// ---------------------------------------------------------------------------

/// Checks that the binary-search keys of a subtable are ordered.
fn cmap_sorted(cd: &[u8], o: usize, format: u16) -> bool {
    match format {
        4 => {
            let seg = rd_u16(cd, o + 6).unwrap_or(0) as usize / 2;
            let mut prev = 0u16;
            for i in 0..seg {
                let Some(e) = rd_u16(cd, o + 14 + 2 * i) else { return false };
                if e < prev {
                    return false;
                }
                prev = e;
            }
            true
        }
        12 | 13 => {
            let n = cmap12_groups(cd, o);
            let mut prev = 0u32;
            for i in 0..n {
                let Some(s) = rd_u32(cd, o + 16 + 12 * i) else { return false };
                if s < prev {
                    return false;
                }
                prev = s;
            }
            true
        }
        _ => true,
    }
}

/// Number of format 12/13 groups, clamped to the data present.
fn cmap12_groups(cd: &[u8], o: usize) -> usize {
    let n = rd_u32(cd, o + 12).unwrap_or(0) as usize;
    n.min(cd.len().saturating_sub(o + 16) / 12)
}

fn cmap_sub_lookup(cd: &[u8], s: &CmapSub, code: u32) -> Option<u16> {
    let o = s.off;
    match s.format {
        0 => {
            if code < 256 {
                rd_u8(cd, o + 6 + code as usize).map(u16::from)
            } else {
                None
            }
        }
        2 => cmap2_lookup(cd, o, code),
        4 => cmap4_lookup(cd, o, code, s.sorted),
        6 => {
            let first = rd_u16(cd, o + 6)? as u32;
            let count = rd_u16(cd, o + 8)? as u32;
            let i = code.checked_sub(first)?;
            if i < count {
                rd_u16(cd, o + 10 + 2 * i as usize)
            } else {
                None
            }
        }
        10 => {
            let first = rd_u32(cd, o + 12)?;
            let count = rd_u32(cd, o + 16)?;
            let i = code.checked_sub(first)?;
            if i < count {
                rd_u16(cd, o + 20 + 2 * i as usize)
            } else {
                None
            }
        }
        12 | 13 => cmap12_lookup(cd, o, code, s.sorted, s.format == 13),
        _ => None,
    }
}

fn cmap2_lookup(cd: &[u8], o: usize, code: u32) -> Option<u16> {
    if code > 0xFFFF {
        return None;
    }
    let keys = o + 6;
    let (hi, lo) = (code >> 8, code & 0xFF);
    let sub = if hi == 0 {
        // A single-byte code is valid only if that byte is not a lead byte.
        if rd_u16(cd, keys + 2 * lo as usize)? / 8 != 0 {
            return None;
        }
        0
    } else {
        let k = rd_u16(cd, keys + 2 * hi as usize)? / 8;
        if k == 0 {
            return None;
        }
        k as usize
    };
    let sh = keys + 512 + 8 * sub;
    let first = rd_u16(cd, sh)? as u32;
    let count = rd_u16(cd, sh + 2)? as u32;
    let delta = rd_u16(cd, sh + 4)?;
    let range_offset = rd_u16(cd, sh + 6)? as usize;
    let idx = lo.checked_sub(first)?;
    if idx >= count {
        return None;
    }
    let g = rd_u16(cd, sh + 6 + range_offset + 2 * idx as usize)?;
    if g == 0 {
        Some(0)
    } else {
        Some(g.wrapping_add(delta))
    }
}

fn cmap4_lookup(cd: &[u8], o: usize, code: u32, sorted: bool) -> Option<u16> {
    if code > 0xFFFF {
        return None;
    }
    let c = code as u16;
    let seg = rd_u16(cd, o + 6)? as usize / 2;
    if seg == 0 {
        return None;
    }
    let ends = o + 14;
    let starts = ends + 2 * seg + 2;
    let deltas = starts + 2 * seg;
    let ranges = deltas + 2 * seg;
    let try_seg = |i: usize| -> Option<u16> {
        let end = rd_u16(cd, ends + 2 * i)?;
        let start = rd_u16(cd, starts + 2 * i)?;
        if c < start || c > end {
            return None;
        }
        let delta = rd_u16(cd, deltas + 2 * i)?;
        let ro = rd_u16(cd, ranges + 2 * i)? as usize;
        if ro == 0 {
            return Some(c.wrapping_add(delta));
        }
        let g = rd_u16(cd, ranges + 2 * i + ro + 2 * (c - start) as usize)?;
        Some(if g == 0 { 0 } else { g.wrapping_add(delta) })
    };
    if sorted {
        // First segment whose endCode >= c.
        let (mut lo, mut hi) = (0usize, seg);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if rd_u16(cd, ends + 2 * mid)? < c {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < seg {
            try_seg(lo)
        } else {
            None
        }
    } else {
        (0..seg).find_map(|i| try_seg(i).filter(|&g| g != 0))
    }
}

fn cmap12_lookup(cd: &[u8], o: usize, code: u32, sorted: bool, many_to_one: bool) -> Option<u16> {
    let n = cmap12_groups(cd, o);
    let base = o + 16;
    let hit = |i: usize| -> Option<u16> {
        let r = base + 12 * i;
        let (s, e, g) = (rd_u32(cd, r)?, rd_u32(cd, r + 4)?, rd_u32(cd, r + 8)?);
        if code < s || code > e {
            return None;
        }
        let gid = if many_to_one { g } else { g.checked_add(code - s)? };
        u16::try_from(gid).ok()
    };
    if sorted {
        // Last group whose startCharCode <= code.
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if rd_u32(cd, base + 12 * mid)? <= code {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == 0 {
            None
        } else {
            hit(lo - 1)
        }
    } else {
        (0..n).find_map(|i| hit(i).filter(|&g| g != 0))
    }
}

// ---------------------------------------------------------------------------
// Static tables
// ---------------------------------------------------------------------------

fn mac_roman_char(b: u8) -> char {
    if b < 0x80 {
        b as char
    } else {
        char::from_u32(MAC_ROMAN_HIGH[(b - 0x80) as usize] as u32).unwrap_or('\u{FFFD}')
    }
}

/// Mac OS Roman, bytes 0x80..=0xFF.
const MAC_ROMAN_HIGH: [u16; 128] = [
    0x00C4, 0x00C5, 0x00C7, 0x00C9, 0x00D1, 0x00D6, 0x00DC, 0x00E1, 0x00E0, 0x00E2, 0x00E4, 0x00E3, 0x00E5,
    0x00E7, 0x00E9, 0x00E8, 0x00EA, 0x00EB, 0x00ED, 0x00EC, 0x00EE, 0x00EF, 0x00F1, 0x00F3, 0x00F2, 0x00F4,
    0x00F6, 0x00F5, 0x00FA, 0x00F9, 0x00FB, 0x00FC, 0x2020, 0x00B0, 0x00A2, 0x00A3, 0x00A7, 0x2022, 0x00B6,
    0x00DF, 0x00AE, 0x00A9, 0x2122, 0x00B4, 0x00A8, 0x2260, 0x00C6, 0x00D8, 0x221E, 0x00B1, 0x2264, 0x2265,
    0x00A5, 0x00B5, 0x2202, 0x2211, 0x220F, 0x03C0, 0x222B, 0x00AA, 0x00BA, 0x03A9, 0x00E6, 0x00F8, 0x00BF,
    0x00A1, 0x00AC, 0x221A, 0x0192, 0x2248, 0x2206, 0x00AB, 0x00BB, 0x2026, 0x00A0, 0x00C0, 0x00C3, 0x00D5,
    0x0152, 0x0153, 0x2013, 0x2014, 0x201C, 0x201D, 0x2018, 0x2019, 0x00F7, 0x25CA, 0x00FF, 0x0178, 0x2044,
    0x20AC, 0x2039, 0x203A, 0xFB01, 0xFB02, 0x2021, 0x00B7, 0x201A, 0x201E, 0x2030, 0x00C2, 0x00CA, 0x00C1,
    0x00CB, 0x00C8, 0x00CD, 0x00CE, 0x00CF, 0x00CC, 0x00D3, 0x00D4, 0xF8FF, 0x00D2, 0x00DA, 0x00DB, 0x00D9,
    0x0131, 0x02C6, 0x02DC, 0x00AF, 0x02D8, 0x02D9, 0x02DA, 0x00B8, 0x02DD, 0x02DB, 0x02C7,
];

/// The 258 standard Macintosh glyph names used by `post` formats 1 and 2.
const MAC_GLYPH_NAMES: [&str; 258] = [
    ".notdef", ".null", "nonmarkingreturn", "space", "exclam", "quotedbl", "numbersign", "dollar", "percent",
    "ampersand", "quotesingle", "parenleft", "parenright", "asterisk", "plus", "comma", "hyphen", "period",
    "slash", "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "colon",
    "semicolon", "less", "equal", "greater", "question", "at", "A", "B", "C", "D", "E", "F", "G", "H", "I",
    "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z", "bracketleft",
    "backslash", "bracketright", "asciicircum", "underscore", "grave", "a", "b", "c", "d", "e", "f", "g", "h",
    "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z", "braceleft",
    "bar", "braceright", "asciitilde", "Adieresis", "Aring", "Ccedilla", "Eacute", "Ntilde", "Odieresis",
    "Udieresis", "aacute", "agrave", "acircumflex", "adieresis", "atilde", "aring", "ccedilla", "eacute",
    "egrave", "ecircumflex", "edieresis", "iacute", "igrave", "icircumflex", "idieresis", "ntilde", "oacute",
    "ograve", "ocircumflex", "odieresis", "otilde", "uacute", "ugrave", "ucircumflex", "udieresis", "dagger",
    "degree", "cent", "sterling", "section", "bullet", "paragraph", "germandbls", "registered", "copyright",
    "trademark", "acute", "dieresis", "notequal", "AE", "Oslash", "infinity", "plusminus", "lessequal",
    "greaterequal", "yen", "mu", "partialdiff", "summation", "product", "pi", "integral", "ordfeminine",
    "ordmasculine", "Omega", "ae", "oslash", "questiondown", "exclamdown", "logicalnot", "radical", "florin",
    "approxequal", "Delta", "guillemotleft", "guillemotright", "ellipsis", "nonbreakingspace", "Agrave",
    "Atilde", "Otilde", "OE", "oe", "endash", "emdash", "quotedblleft", "quotedblright", "quoteleft",
    "quoteright", "divide", "lozenge", "ydieresis", "Ydieresis", "fraction", "currency", "guilsinglleft",
    "guilsinglright", "fi", "fl", "daggerdbl", "periodcentered", "quotesinglbase", "quotedblbase",
    "perthousand", "Acircumflex", "Ecircumflex", "Aacute", "Edieresis", "Egrave", "Iacute", "Icircumflex",
    "Idieresis", "Igrave", "Oacute", "Ocircumflex", "apple", "Ograve", "Uacute", "Ucircumflex", "Ugrave",
    "dotlessi", "circumflex", "tilde", "macron", "breve", "dotaccent", "ring", "cedilla", "hungarumlaut",
    "ogonek", "caron", "Lslash", "lslash", "Scaron", "scaron", "Zcaron", "zcaron", "brokenbar", "Eth", "eth",
    "Yacute", "yacute", "Thorn", "thorn", "minus", "multiply", "onesuperior", "twosuperior", "threesuperior",
    "onehalf", "onequarter", "threequarters", "franc", "Gbreve", "gbreve", "Idotaccent", "Scedilla",
    "scedilla", "Cacute", "cacute", "Ccaron", "ccaron", "dcroat",
];

#[cfg(test)]
mod tests {
    use super::super::outline::{RecordingSink, Seg};
    use super::*;
    use std::path::{Path, PathBuf};

    // -------------------------------------------------------------------
    // Helpers
    // -------------------------------------------------------------------

    /// Sink tracking the bounds of every emitted coordinate.
    struct Bounds {
        min: [f32; 2],
        max: [f32; 2],
        contours: usize,
        finite: bool,
    }

    impl Bounds {
        fn new() -> Self {
            Bounds { min: [f32::MAX; 2], max: [f32::MIN; 2], contours: 0, finite: true }
        }
        fn add(&mut self, x: f32, y: f32) {
            self.finite &= x.is_finite() && y.is_finite();
            self.min = [self.min[0].min(x), self.min[1].min(y)];
            self.max = [self.max[0].max(x), self.max[1].max(y)];
        }
    }

    impl OutlineSink for Bounds {
        fn move_to(&mut self, x: f32, y: f32) {
            self.contours += 1;
            self.add(x, y);
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.add(x, y);
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            self.add(x1, y1);
            self.add(x, y);
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            self.add(x1, y1);
            self.add(x2, y2);
            self.add(x, y);
        }
        fn close(&mut self) {}
    }

    fn open(path: &str) -> Option<SfntFont> {
        let data = std::fs::read(path).ok()?;
        Some(SfntFont::parse(data.into(), 0).expect(path))
    }

    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if matches!(
                p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
                Some("ttf" | "otf" | "ttc")
            ) {
                if let Ok(c) = p.canonicalize() {
                    out.push(c);
                }
            }
        }
    }

    fn system_font_files() -> Vec<PathBuf> {
        let mut v = Vec::new();
        walk(Path::new("/usr/share/fonts/truetype"), &mut v);
        walk(Path::new("/usr/share/fonts/opentype"), &mut v);
        v.sort();
        v.dedup();
        v
    }

    fn glyph_header_bbox(f: &SfntFont, gid: u16) -> Option<(bool, [i16; 4])> {
        let g = f.glyph_data(gid)?;
        let nc = rd_i16(g, 0)?;
        Some((nc < 0, [rd_i16(g, 2)?, rd_i16(g, 4)?, rd_i16(g, 6)?, rd_i16(g, 8)?]))
    }

    fn outline_bounds(f: &SfntFont, gid: u16) -> Option<Bounds> {
        let mut b = Bounds::new();
        if f.glyph_outline(gid, &mut b) {
            Some(b)
        } else {
            None
        }
    }

    fn segs(f: &SfntFont, gid: u16) -> Vec<Seg> {
        let mut s = RecordingSink::default();
        assert!(f.glyph_outline(gid, &mut s), "glyph {gid} has no outline");
        s.segs
    }

    // -------------------------------------------------------------------
    // Synthetic font builder
    // -------------------------------------------------------------------

    fn be16(v: &mut Vec<u8>, x: u16) {
        v.extend_from_slice(&x.to_be_bytes());
    }
    fn be32(v: &mut Vec<u8>, x: u32) {
        v.extend_from_slice(&x.to_be_bytes());
    }

    fn sfnt(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let n = tables.len();
        let mut out = Vec::new();
        be32(&mut out, 0x0001_0000);
        be16(&mut out, n as u16);
        out.extend_from_slice(&[0; 6]);
        let mut body = Vec::new();
        for (tag, data) in tables {
            out.extend_from_slice(&tag[..]);
            be32(&mut out, 0);
            be32(&mut out, (12 + 16 * n + body.len()) as u32);
            be32(&mut out, data.len() as u32);
            body.extend_from_slice(data);
            while body.len() % 4 != 0 {
                body.push(0);
            }
        }
        out.extend_from_slice(&body);
        out
    }

    fn head(upem: u16, bbox: [i16; 4], loc_format: i16) -> Vec<u8> {
        let mut h = vec![0u8; 54];
        h[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        h[18..20].copy_from_slice(&upem.to_be_bytes());
        for (i, v) in bbox.iter().enumerate() {
            h[36 + 2 * i..38 + 2 * i].copy_from_slice(&v.to_be_bytes());
        }
        h[50..52].copy_from_slice(&loc_format.to_be_bytes());
        h
    }

    fn maxp(n: u16) -> Vec<u8> {
        let mut m = Vec::new();
        be32(&mut m, 0x0000_5000);
        be16(&mut m, n);
        m
    }

    fn hhea(asc: i16, desc: i16, nhm: u16) -> Vec<u8> {
        let mut h = vec![0u8; 36];
        h[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        h[4..6].copy_from_slice(&asc.to_be_bytes());
        h[6..8].copy_from_slice(&desc.to_be_bytes());
        h[34..36].copy_from_slice(&nhm.to_be_bytes());
        h
    }

    /// Simple glyph with uncompressed flags and 16-bit coordinates.
    fn simple_glyph(contours: &[&[(i16, i16, bool)]]) -> Vec<u8> {
        let all: Vec<&(i16, i16, bool)> = contours.iter().flat_map(|c| c.iter()).collect();
        let mut g = Vec::new();
        be16(&mut g, contours.len() as u16);
        let xs = all.iter().map(|p| p.0);
        let ys = all.iter().map(|p| p.1);
        for v in [xs.clone().min(), ys.clone().min(), xs.max(), ys.max()] {
            be16(&mut g, v.unwrap_or(0) as u16);
        }
        let mut end = 0usize;
        for c in contours {
            end += c.len();
            be16(&mut g, (end - 1) as u16);
        }
        be16(&mut g, 0);
        for p in &all {
            g.push(p.2 as u8);
        }
        let (mut px, mut py) = (0i16, 0i16);
        for p in &all {
            be16(&mut g, p.0.wrapping_sub(px) as u16);
            px = p.0;
        }
        for p in &all {
            be16(&mut g, p.1.wrapping_sub(py) as u16);
            py = p.1;
        }
        g
    }

    /// Composite glyph; each part is (flags, gid, arg1, arg2, transform).
    /// Arguments are always written as words.
    fn composite(parts: &[(u16, u16, i16, i16, &[i16])]) -> Vec<u8> {
        let mut g = Vec::new();
        be16(&mut g, 0xFFFF);
        g.extend_from_slice(&[0; 8]);
        for (i, &(flags, gid, a1, a2, xf)) in parts.iter().enumerate() {
            let more = if i + 1 < parts.len() { MORE_COMPONENTS } else { 0 };
            be16(&mut g, flags | more | ARG_1_AND_2_ARE_WORDS);
            be16(&mut g, gid);
            be16(&mut g, a1 as u16);
            be16(&mut g, a2 as u16);
            for &v in xf {
                be16(&mut g, v as u16);
            }
        }
        g
    }

    fn glyf_loca(glyphs: &[Vec<u8>], long: bool) -> (Vec<u8>, Vec<u8>) {
        let (mut glyf, mut loca) = (Vec::new(), Vec::new());
        let push = |loca: &mut Vec<u8>, off: usize| {
            if long {
                be32(loca, off as u32)
            } else {
                be16(loca, (off / 2) as u16)
            }
        };
        for g in glyphs {
            push(&mut loca, glyf.len());
            glyf.extend_from_slice(g);
            if glyf.len() % 2 == 1 {
                glyf.push(0);
            }
        }
        push(&mut loca, glyf.len());
        (glyf, loca)
    }

    fn square(x0: i16, y0: i16, s: i16) -> Vec<u8> {
        simple_glyph(&[&[(x0, y0, true), (x0 + s, y0, true), (x0 + s, y0 + s, true), (x0, y0 + s, true)]])
    }

    /// TrueType font from glyph records, with full control over head/maxp.
    fn tt_font(glyphs: &[Vec<u8>], long: bool, loc_format: Option<i16>, num_glyphs: Option<u16>) -> Vec<u8> {
        let (glyf, loca) = glyf_loca(glyphs, long);
        let mut t: Vec<(&[u8; 4], Vec<u8>)> = Vec::new();
        if let Some(n) = num_glyphs {
            t.push((b"maxp", maxp(n)));
        }
        if let Some(lf) = loc_format {
            t.push((b"head", head(1000, [0, -200, 1000, 800], lf)));
        }
        t.push((b"loca", loca));
        t.push((b"glyf", glyf));
        sfnt(&t)
    }

    fn parse_vec(v: Vec<u8>) -> SfntFont {
        SfntFont::parse(v.into(), 0).expect("synthetic font")
    }

    /// Wraps fonts into a TrueType Collection, relocating table offsets.
    fn ttc(fonts: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"ttcf");
        be32(&mut out, 0x0001_0000);
        be32(&mut out, fonts.len() as u32);
        let mut pos = 12 + 4 * fonts.len();
        let mut body = Vec::new();
        for f in fonts {
            be32(&mut out, pos as u32);
            let mut f = f.clone();
            let n = u16::from_be_bytes([f[4], f[5]]) as usize;
            for i in 0..n {
                let r = 12 + 16 * i + 8;
                let o = u32::from_be_bytes([f[r], f[r + 1], f[r + 2], f[r + 3]]) + pos as u32;
                f[r..r + 4].copy_from_slice(&o.to_be_bytes());
            }
            pos += f.len();
            body.extend_from_slice(&f);
        }
        out.extend_from_slice(&body);
        out
    }

    // -------------------------------------------------------------------
    // API exerciser for robustness tests
    // -------------------------------------------------------------------

    const PROBE_CODES: [u32; 14] =
        [0, 0x20, 0x41, 0x7F, 0xFF, 0x100, 0x416, 0x8140, 0xF041, 0xFFFF, 0x10000, 0x1F600, 0x10FFFF, u32::MAX];

    fn exercise(f: &SfntFont, deep: bool) {
        let _ = (f.units_per_em(), f.bbox(), f.ascender(), f.descender(), f.has_glyf());
        let _ = (f.cff_table().map(<[u8]>::len), f.table(b"OS/2").map(<[u8]>::len), format!("{f:?}"));
        let n = f.num_glyphs() as u32;
        let mut gids: Vec<u16> = (0..6).collect();
        for k in 1..8u32 {
            gids.push((n * k / 8) as u16);
        }
        gids.extend([n.saturating_sub(1) as u16, n.min(65535) as u16, u16::MAX]);
        for cp in [0x41, 0x61, 0xC5, 0x416, 0x30, 0x20, 0x4E00, 0x1F600] {
            if let Some(g) = f.lookup_unicode(cp) {
                assert!(g != 0 && (n == 0 || (g as u32) < n));
                gids.push(g);
            }
        }
        let mut b = Bounds::new();
        for &g in &gids {
            f.glyph_outline(g, &mut b);
            let _ = f.advance_width(g);
            let _ = f.glyph_name(g);
        }
        assert!(b.finite);
        for (p, e) in f.cmap_subtables() {
            for code in PROBE_CODES {
                let _ = f.cmap_lookup(p, e, code);
            }
        }
        let _ = (f.family_name(), f.postscript_name());
        if deep {
            let _ = (f.glyph_by_name("A"), f.glyph_by_name("no-such-glyph"));
        }
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    /// Truncates and corrupts `orig` in many places, calling every API.
    fn fuzz_font(orig: &[u8], index: u32, random_positions: usize, seed: u64) -> usize {
        let base = SfntFont::parse(orig.to_vec().into(), index).expect("fuzz base font");
        let len = orig.len();
        let mut rng = Rng(seed | 1);
        let mut runs = 0usize;
        let mut run = |bytes: Vec<u8>, deep: bool| {
            if let Ok(f) = SfntFont::parse(bytes.into(), index) {
                exercise(&f, deep);
            }
            runs += 1;
        };

        // Truncations: every short length, then evenly spread cuts.
        for cut in (0..len.min(300)).chain((0..len).step_by((len / 300).max(1))) {
            run(orig[..cut].to_vec(), cut % 7 == 0);
        }
        // Single byte changes: header, directory, the start of every table,
        // and random positions.
        let dir_len = 12 + 16 * rd_u16(orig, 4).unwrap_or(0) as usize;
        let mut positions: Vec<usize> = (0..dir_len.min(len)).collect();
        for t in &base.tables {
            positions.extend(t.off..(t.off + 64).min(t.off + t.len));
            for _ in 0..16 {
                positions.push(t.off + rng.next() as usize % t.len);
            }
        }
        for _ in 0..random_positions {
            positions.push(rng.next() as usize % len);
        }
        for (i, &p) in positions.iter().enumerate() {
            let o = orig[p];
            for v in [0x00, 0xFF, o ^ 0x80, o.wrapping_add(1)] {
                if v != o {
                    let mut m = orig.to_vec();
                    m[p] = v;
                    run(m, i % 16 == 0);
                }
            }
        }
        // Multi-byte random corruption.
        for i in 0..random_positions {
            let mut m = orig.to_vec();
            for _ in 0..1 + i % 8 {
                let p = rng.next() as usize % len;
                m[p] = rng.next() as u8;
            }
            run(m, i % 16 == 0);
        }
        runs
    }

    // -------------------------------------------------------------------
    // System fonts
    // -------------------------------------------------------------------

    #[test]
    fn is_send_sync() {
        fn check<T: Send + Sync>() {}
        check::<SfntFont>();
    }

    #[test]
    fn system_fonts_parse_and_outline() {
        let files = system_font_files();
        if files.is_empty() {
            eprintln!("no system fonts found; skipping");
            return;
        }
        let (mut faces, mut glyphs, mut composites, mut with_a, mut with_zhe) = (0, 0, 0, 0, 0);
        let mut header_mismatch = Vec::new();
        let mut out_of_head_bbox = 0usize;
        for path in &files {
            let data: FontData = std::fs::read(path).unwrap().into();
            let n_faces = if &data[0..4] == b"ttcf" { rd_u32(&data, 8).unwrap() } else { 1 };
            for idx in 0..n_faces {
                let f = SfntFont::parse(data.clone(), idx).unwrap_or_else(|e| panic!("{path:?}#{idx}: {e}"));
                faces += 1;
                let n = f.num_glyphs();
                assert!(n > 0, "{path:?}");
                assert!((16..=16384).contains(&f.units_per_em()));
                // Well-formed fonts: loca agrees exactly with maxp.
                assert_eq!(Some(n), f.maxp_glyphs, "{path:?}");
                let bitmap_only = f.table(b"CBDT").is_some() || f.table(b"sbix").is_some();
                assert!(f.has_glyf() || f.cff_table().is_some() || bitmap_only, "{path:?}");
                assert!(f.postscript_name().is_some(), "{path:?}");
                assert!(f.family_name().is_some(), "{path:?}");
                assert!(f.ascender() > 0 && f.descender() <= 0, "{path:?}");
                if f.table(b"hmtx").is_some() {
                    assert!(f.advance_width(0).is_some(), "{path:?}");
                    assert!(f.advance_width(n - 1).is_some(), "{path:?}");
                    assert!(f.advance_width(n).is_none(), "{path:?}");
                }
                if let Some(g) = f.lookup_unicode('A' as u32) {
                    with_a += 1;
                    if f.has_glyf() {
                        assert!(outline_bounds(&f, g).is_some(), "{path:?}: no outline for 'A'");
                    }
                }
                if f.lookup_unicode(0x416).is_some() {
                    with_zhe += 1;
                }
                if !f.has_glyf() {
                    assert!(!f.glyph_outline(0, &mut Bounds::new()));
                    continue;
                }
                let hb = f.bbox();
                for gid in 0..n {
                    let b = outline_bounds(&f, gid);
                    let hdr = glyph_header_bbox(&f, gid);
                    let Some(b) = b else { continue };
                    glyphs += 1;
                    assert!(b.finite);
                    let Some((is_comp, h)) = hdr else { panic!("{path:?}: outline without data") };
                    composites += is_comp as usize;
                    let tol = if is_comp { 2.0 } else { 1.0 };
                    let ok = (b.min[0] - h[0] as f32).abs() <= tol
                        && (b.min[1] - h[1] as f32).abs() <= tol
                        && (b.max[0] - h[2] as f32).abs() <= tol
                        && (b.max[1] - h[3] as f32).abs() <= tol;
                    if !ok {
                        header_mismatch.push(format!(
                            "{}#{idx} gid {gid} comp={is_comp}: outline {:?}-{:?} header {h:?}",
                            path.display(),
                            b.min,
                            b.max
                        ));
                    }
                    if b.min[0] < hb[0] as f32 - 1.0
                        || b.min[1] < hb[1] as f32 - 1.0
                        || b.max[0] > hb[2] as f32 + 1.0
                        || b.max[1] > hb[3] as f32 + 1.0
                    {
                        out_of_head_bbox += 1;
                    }
                }
            }
        }
        eprintln!(
            "{faces} faces, {glyphs} outlines ({composites} composite), 'A' in {with_a}, 'Ж' in {with_zhe}, \
             {} header bbox mismatches, {out_of_head_bbox} outside head bbox",
            header_mismatch.len()
        );
        for m in header_mismatch.iter().take(20) {
            eprintln!("  {m}");
        }
        assert!(faces > 10);
        assert!(composites > 1000);
        assert!(with_a > 50);
        assert!(with_zhe > 5);
        // Header bboxes are written by font compilers from the same points.
        assert!(header_mismatch.len() * 1000 <= glyphs, "too many glyph bbox mismatches");
        assert!(out_of_head_bbox * 1000 <= glyphs, "too many outlines outside the font bbox");
    }

    #[test]
    fn dejavu_sans() {
        let Some(f) = open("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf") else { return };
        assert_eq!(f.units_per_em(), 2048);
        assert!(f.has_glyf() && f.cff_table().is_none());
        assert_eq!(f.family_name().as_deref(), Some("DejaVu Sans"));
        assert_eq!(f.postscript_name().as_deref(), Some("DejaVuSans"));

        let a = f.lookup_unicode('A' as u32).unwrap();
        assert_eq!(f.glyph_name(a).as_deref(), Some("A"));
        assert_eq!(f.glyph_by_name("A"), Some(a));
        assert_eq!(f.advance_width(a), Some(1401));
        assert_eq!(f.cmap_lookup(3, 1, 'A' as u32), Some(a));
        assert_eq!(f.glyph_by_name(".notdef"), Some(0));
        assert_eq!(f.glyph_by_name("no-such-glyph"), None);

        let zhe = f.lookup_unicode(0x416).unwrap();
        assert_eq!(f.glyph_name(zhe).as_deref(), Some("uni0416"));
        assert_eq!(f.glyph_by_name("uni0416"), Some(zhe));

        // Every named glyph maps back to itself (names are unique here).
        for gid in 0..f.num_glyphs() {
            if let Some(n) = f.glyph_name(gid) {
                assert_eq!(f.glyph_by_name(&n), Some(gid), "{n}");
            }
        }

        // 'Å' has more contours than 'A' (composite or not, depending on the build).
        let aring = f.lookup_unicode(0xC5).unwrap();
        let ba = outline_bounds(&f, a).unwrap();
        let br = outline_bounds(&f, aring).unwrap();
        assert!(br.contours > ba.contours);
        assert!(br.max[1] > ba.max[1] + 100.0);
        assert!(f.lookup_unicode(0x10FFFF).is_none());
    }

    #[test]
    fn liberation_sans_metrics() {
        let Some(f) = open("/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf") else { return };
        // Metric compatible with Arial.
        assert_eq!(f.units_per_em(), 2048);
        assert_eq!(f.advance_width(f.lookup_unicode('A' as u32).unwrap()), Some(1366));
        assert_eq!(f.advance_width(f.lookup_unicode(' ' as u32).unwrap()), Some(569));
        assert_eq!(f.postscript_name().as_deref(), Some("LiberationSans"));
        assert_eq!(f.family_name().as_deref(), Some("Liberation Sans"));
        assert!(f.lookup_unicode(0x416).is_some());
    }

    #[test]
    fn opentype_cff() {
        let Some(f) = open("/usr/share/fonts/opentype/urw-base35/NimbusSans-Regular.otf") else { return };
        assert!(!f.has_glyf());
        let cff = f.cff_table().unwrap();
        assert_eq!(cff[0], 1); // CFF major version
        assert_eq!(f.units_per_em(), 1000);
        // Metric compatible with Helvetica.
        let a = f.lookup_unicode('A' as u32).unwrap();
        assert_eq!(f.advance_width(a), Some(667));
        assert_eq!(f.advance_width(f.lookup_unicode(' ' as u32).unwrap()), Some(278));
        assert!(!f.glyph_outline(a, &mut Bounds::new()));
        assert_eq!(f.postscript_name().as_deref(), Some("NimbusSans-Regular"));
    }

    #[test]
    fn collection() {
        let path = "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc";
        let Ok(data) = std::fs::read(path) else { return };
        let data: FontData = data.into();
        let n = rd_u32(&data, 8).unwrap();
        assert!(n > 1);
        let mut names = Vec::new();
        for i in 0..n {
            let f = SfntFont::parse(data.clone(), i).unwrap();
            assert!(f.cff_table().is_some());
            assert!(f.lookup_unicode(0x4E00).is_some());
            assert!(f.lookup_unicode('A' as u32).is_some());
            names.push(f.postscript_name().unwrap());
        }
        names.sort();
        names.dedup();
        assert_eq!(names.len(), n as usize);
        assert!(SfntFont::parse(data.clone(), n).is_err());
    }

    // -------------------------------------------------------------------
    // Synthetic fonts
    // -------------------------------------------------------------------

    #[test]
    fn off_curve_contours() {
        let all_off = simple_glyph(&[&[(0, 0, false), (100, 0, false), (100, 100, false), (0, 100, false)]]);
        let last_on = simple_glyph(&[&[(50, 0, false), (100, 50, true), (0, 50, true)]]);
        let mixed = simple_glyph(&[&[(0, 0, true), (50, 0, false), (100, 0, false), (100, 100, true)]]);
        let f = parse_vec(tt_font(&[vec![], all_off, last_on, mixed], false, Some(0), Some(4)));
        use Seg::*;
        assert_eq!(
            segs(&f, 1),
            vec![
                Move(0.0, 50.0),
                Quad(0.0, 0.0, 50.0, 0.0),
                Quad(100.0, 0.0, 100.0, 50.0),
                Quad(100.0, 100.0, 50.0, 100.0),
                Quad(0.0, 100.0, 0.0, 50.0),
                Close
            ]
        );
        assert_eq!(segs(&f, 2), vec![Move(0.0, 50.0), Quad(50.0, 0.0, 100.0, 50.0), Close]);
        assert_eq!(
            segs(&f, 3),
            vec![Move(0.0, 0.0), Quad(50.0, 0.0, 75.0, 0.0), Quad(100.0, 0.0, 100.0, 100.0), Close]
        );
        // Empty glyph and out-of-range glyph.
        assert!(!f.glyph_outline(0, &mut Bounds::new()));
        assert!(!f.glyph_outline(4, &mut Bounds::new()));
    }

    #[test]
    fn composite_transforms() {
        let half = 0x2000i16; // 0.5 in F2Dot14
        let one = 0x4000i16;
        let glyphs = vec![
            vec![],
            square(0, 0, 100),
            composite(&[
                // scaled by 0.5, offset (10, 20)
                (ARGS_ARE_XY_VALUES | WE_HAVE_A_SCALE, 1, 10, 20, &[half]),
                // point matching: parent point 2 (60,70) <- component point 0
                (0, 1, 2, 0, &[]),
                // rotation by 90 degrees
                (ARGS_ARE_XY_VALUES | WE_HAVE_A_TWO_BY_TWO, 1, 0, 0, &[0, one, -one, 0]),
                // scaled offset: (100, 100) * 0.5
                (ARGS_ARE_XY_VALUES | WE_HAVE_A_SCALE | SCALED_COMPONENT_OFFSET, 1, 100, 100, &[half]),
                // x/y scale, unscaled offset
                (ARGS_ARE_XY_VALUES | WE_HAVE_AN_X_AND_Y_SCALE, 1, 5, 5, &[one, half]),
            ]),
        ];
        let f = parse_vec(tt_font(&glyphs, false, Some(0), Some(3)));
        let s = segs(&f, 2);
        let moves: Vec<&Seg> = s.iter().filter(|s| matches!(s, Seg::Move(..))).collect();
        assert_eq!(moves.len(), 5);
        use Seg::*;
        let sq = |x0: f32, y0: f32, w: f32, h: f32| {
            vec![Move(x0, y0), Line(x0 + w, y0), Line(x0 + w, y0 + h), Line(x0, y0 + h), Close]
        };
        let mut expect = sq(10.0, 20.0, 50.0, 50.0);
        expect.extend(sq(60.0, 70.0, 100.0, 100.0));
        expect.extend(vec![Move(0.0, 0.0), Line(0.0, 100.0), Line(-100.0, 100.0), Line(-100.0, 0.0), Close]);
        expect.extend(sq(50.0, 50.0, 50.0, 50.0));
        expect.extend(sq(5.0, 5.0, 100.0, 50.0));
        assert_eq!(s, expect);
    }

    #[test]
    fn composite_recursion_is_bounded() {
        let glyphs = vec![
            square(0, 0, 10),
            // 1: references itself, then a square
            composite(&[(ARGS_ARE_XY_VALUES, 1, 0, 0, &[]), (ARGS_ARE_XY_VALUES, 0, 0, 0, &[])]),
            // 2 <-> 3: mutual recursion with nothing else
            composite(&[(ARGS_ARE_XY_VALUES, 3, 0, 0, &[])]),
            composite(&[(ARGS_ARE_XY_VALUES, 2, 0, 0, &[])]),
            // 4: exponential fan-out
            composite(&[
                (ARGS_ARE_XY_VALUES, 4, 0, 0, &[]),
                (ARGS_ARE_XY_VALUES, 4, 0, 0, &[]),
                (ARGS_ARE_XY_VALUES, 4, 0, 0, &[]),
                (ARGS_ARE_XY_VALUES, 0, 0, 0, &[]),
            ]),
            // 5: refers to a missing glyph and to a square
            composite(&[(ARGS_ARE_XY_VALUES, 999, 0, 0, &[]), (ARGS_ARE_XY_VALUES, 0, 7, 7, &[])]),
        ];
        let f = parse_vec(tt_font(&glyphs, true, Some(1), Some(6)));
        let b = outline_bounds(&f, 1).unwrap();
        assert!(b.contours >= MAX_COMPOSITE_DEPTH as usize && b.contours <= MAX_COMPOSITE_DEPTH as usize + 1);
        assert!(outline_bounds(&f, 2).is_none());
        assert!(outline_bounds(&f, 3).is_none());
        let t = std::time::Instant::now();
        let _ = outline_bounds(&f, 4);
        assert!(t.elapsed().as_secs() < 2);
        assert_eq!(segs(&f, 5)[0], Seg::Move(7.0, 7.0));
    }

    #[test]
    fn loca_format_detection() {
        let glyphs = vec![vec![], square(0, 0, 100), square(10, 10, 300), vec![], square(5, 5, 5)];
        for long in [false, true] {
            // Correct header, wrong header, missing head, missing head + maxp.
            for (lf, n) in [(Some(long as i16), Some(5)), (Some(!long as i16), Some(5)), (None, Some(5)), (None, None)]
            {
                let f = parse_vec(tt_font(&glyphs, long, lf, n));
                assert_eq!(f.loca_info().long, long, "long={long} lf={lf:?} n={n:?}");
                assert_eq!(f.num_glyphs(), 5);
                assert!(f.glyph_outline(1, &mut Bounds::new()));
                assert_eq!(outline_bounds(&f, 2).unwrap().max, [310.0, 310.0]);
                assert!(!f.glyph_outline(3, &mut Bounds::new()));
                assert_eq!(outline_bounds(&f, 4).unwrap().min, [5.0, 5.0]);
                if lf.is_none() {
                    assert_eq!(f.units_per_em(), 1000);
                    assert_eq!(f.ascender(), 800);
                    assert_eq!(f.descender(), -200);
                }
            }
        }
    }

    #[test]
    fn num_glyphs_smaller_than_loca() {
        let glyphs = vec![vec![], square(0, 0, 10), square(0, 0, 20)];
        let f = parse_vec(tt_font(&glyphs, false, Some(0), Some(1)));
        assert_eq!(f.num_glyphs(), 3);
        assert_eq!(outline_bounds(&f, 2).unwrap().max, [20.0, 20.0]);
    }

    #[test]
    fn glyph_offsets_past_end() {
        let glyphs = vec![square(0, 0, 10), square(0, 0, 20), square(0, 0, 30)];
        let mut v = tt_font(&glyphs, true, Some(1), Some(3));
        // Point the last loca entry far past EOF.
        let f0 = parse_vec(v.clone());
        let loca = f0.loca.unwrap();
        let last = loca.off + 12;
        v[last..last + 4].copy_from_slice(&0x7FFF_FFF0u32.to_be_bytes());
        let f = parse_vec(v.clone());
        assert!(f.glyph_outline(1, &mut Bounds::new()));
        assert!(!f.glyph_outline(2, &mut Bounds::new()));
        // Truncate in the middle of glyph 2: earlier glyphs still load.
        let glyf = f0.glyf.unwrap();
        let f = parse_vec(v[..glyf.off + glyf.len - 4].to_vec());
        assert!(f.glyph_outline(0, &mut Bounds::new()));
        assert!(f.glyph_outline(1, &mut Bounds::new()));
    }

    #[test]
    fn hmtx_long_tail() {
        let mut hmtx = Vec::new();
        for v in [500u16, 0, 600, 0, 7, 8] {
            be16(&mut hmtx, v);
        }
        for with_hhea in [true, false] {
            let mut t: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"maxp", maxp(4)), (b"hmtx", hmtx.clone())];
            if with_hhea {
                t.push((b"hhea", hhea(900, -100, 2)));
            }
            let f = parse_vec(sfnt(&t));
            assert_eq!(f.advance_width(0), Some(500));
            assert_eq!(f.advance_width(1), Some(600));
            assert_eq!(f.advance_width(3), Some(600));
            assert_eq!(f.advance_width(4), None);
            if with_hhea {
                assert_eq!((f.ascender(), f.descender()), (900, -100));
            }
        }
    }

    fn cmap_table(subs: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
        let mut c = Vec::new();
        be16(&mut c, 0);
        be16(&mut c, subs.len() as u16);
        let mut off = 4 + 8 * subs.len();
        for (p, e, s) in subs {
            be16(&mut c, *p);
            be16(&mut c, *e);
            be32(&mut c, off as u32);
            off += s.len();
        }
        for (_, _, s) in subs {
            c.extend_from_slice(s);
        }
        c
    }

    /// Format 4 from (start, end, delta) segments; a final 0xFFFF segment
    /// is appended. Segment `ro_seg` (if any) uses a glyphIdArray instead.
    fn cmap4(segs: &[(u16, u16, u16)], ro_seg: Option<(usize, Vec<u16>)>) -> Vec<u8> {
        let mut segs = segs.to_vec();
        segs.push((0xFFFF, 0xFFFF, 1));
        let n = segs.len();
        let mut s = Vec::new();
        be16(&mut s, 4);
        be16(&mut s, 0);
        be16(&mut s, 0);
        be16(&mut s, 2 * n as u16);
        s.extend_from_slice(&[0; 6]);
        for &(_, e, _) in &segs {
            be16(&mut s, e);
        }
        be16(&mut s, 0);
        for &(st, _, _) in &segs {
            be16(&mut s, st);
        }
        for &(_, _, d) in &segs {
            be16(&mut s, d);
        }
        for i in 0..n {
            match &ro_seg {
                // offset from this idRangeOffset entry to the glyphIdArray
                Some((k, _)) if *k == i => be16(&mut s, (2 * (n - i)) as u16),
                _ => be16(&mut s, 0),
            }
        }
        if let Some((_, ids)) = ro_seg {
            for g in ids {
                be16(&mut s, g);
            }
        }
        s
    }

    #[test]
    fn cmap_formats() {
        // format 0
        let mut f0 = Vec::new();
        be16(&mut f0, 0);
        be16(&mut f0, 262);
        be16(&mut f0, 0);
        let mut arr = [0u8; 256];
        arr[0x41] = 3;
        f0.extend_from_slice(&arr);
        // format 2: single bytes + lead byte 0x81 with trail 0x40..0x41
        let mut f2 = Vec::new();
        be16(&mut f2, 2);
        be16(&mut f2, 0);
        be16(&mut f2, 0);
        for b in 0..256u16 {
            be16(&mut f2, if b == 0x81 { 8 } else { 0 });
        }
        for (first, count, delta, ro) in [(0u16, 256u16, 0u16, 10u16), (0x40, 2, 1, 514)] {
            for v in [first, count, delta, ro] {
                be16(&mut f2, v);
            }
        }
        for b in 0..256u16 {
            be16(&mut f2, if b == 0x42 { 5 } else { 0 });
        }
        be16(&mut f2, 7);
        be16(&mut f2, 8);
        // format 6
        let mut f6 = Vec::new();
        for v in [6u16, 0, 0, 0x20, 3, 10, 11, 12] {
            be16(&mut f6, v);
        }
        // format 10
        let mut f10 = Vec::new();
        be16(&mut f10, 10);
        be16(&mut f10, 0);
        be32(&mut f10, 0);
        be32(&mut f10, 0);
        be32(&mut f10, 0x10000);
        be32(&mut f10, 2);
        be16(&mut f10, 20);
        be16(&mut f10, 21);
        // formats 12 and 13
        let groups = |fmt: u16, g: &[(u32, u32, u32)]| {
            let mut s = Vec::new();
            be16(&mut s, fmt);
            be16(&mut s, 0);
            be32(&mut s, 0);
            be32(&mut s, 0);
            be32(&mut s, g.len() as u32);
            for &(a, b, c) in g {
                be32(&mut s, a);
                be32(&mut s, b);
                be32(&mut s, c);
            }
            s
        };
        let f12 = groups(12, &[(0x41, 0x43, 1), (0x1F600, 0x1F601, 4)]);
        let f12u = groups(12, &[(0x1F600, 0x1F601, 4), (0x41, 0x43, 1)]);
        let f13 = groups(13, &[(0x4E00, 0x4E10, 9)]);
        // format 4: delta segments, one glyphIdArray segment, unsorted copy
        let f4 = cmap4(&[(0x30, 0x39, 1u16.wrapping_sub(0x30)), (0x61, 0x62, 0)], Some((1, vec![15, 0])));
        let f4u = cmap4(&[(0x61, 0x62, 0), (0x30, 0x39, 1u16.wrapping_sub(0x30))], Some((0, vec![15, 0])));

        let cmap = cmap_table(&[
            (1, 0, f0),
            (3, 2, f2),
            (7, 6, f6),
            (7, 10, f10),
            (3, 10, f12),
            (7, 12, f12u),
            (7, 13, f13),
            (3, 1, f4),
            (7, 4, f4u),
        ]);
        let f = parse_vec(sfnt(&[(b"maxp", maxp(30)), (b"cmap", cmap)]));
        assert_eq!(f.cmap_subtables().len(), 9);
        assert_eq!(f.cmap_lookup(1, 0, 0x41), Some(3));
        assert_eq!(f.cmap_lookup(1, 0, 0x42), None);
        assert_eq!(f.cmap_lookup(1, 0, 0x141), None);
        assert_eq!(f.cmap_lookup(3, 2, 0x42), Some(5));
        assert_eq!(f.cmap_lookup(3, 2, 0x81), None);
        assert_eq!(f.cmap_lookup(3, 2, 0x8140), Some(8));
        assert_eq!(f.cmap_lookup(3, 2, 0x8141), Some(9));
        assert_eq!(f.cmap_lookup(3, 2, 0x8142), None);
        assert_eq!(f.cmap_lookup(3, 2, 0x8240), None);
        assert_eq!(f.cmap_lookup(7, 6, 0x21), Some(11));
        assert_eq!(f.cmap_lookup(7, 6, 0x23), None);
        assert_eq!(f.cmap_lookup(7, 10, 0x10001), Some(21));
        assert_eq!(f.cmap_lookup(7, 10, 0x10002), None);
        for (p, e) in [(3, 10), (7, 12)] {
            assert_eq!(f.cmap_lookup(p, e, 0x40), None);
            assert_eq!(f.cmap_lookup(p, e, 0x42), Some(2));
            assert_eq!(f.cmap_lookup(p, e, 0x1F601), Some(5));
            assert_eq!(f.cmap_lookup(p, e, 0x1F602), None);
        }
        assert_eq!(f.cmap_lookup(7, 13, 0x4E05), Some(9));
        assert_eq!(f.cmap_lookup(7, 13, 0x4E11), None);
        for (p, e) in [(3, 1), (7, 4)] {
            assert_eq!(f.cmap_lookup(p, e, 0x30), Some(1));
            assert_eq!(f.cmap_lookup(p, e, 0x39), Some(10));
            assert_eq!(f.cmap_lookup(p, e, 0x61), Some(15));
            assert_eq!(f.cmap_lookup(p, e, 0x62), None);
            assert_eq!(f.cmap_lookup(p, e, 0x63), None);
            assert_eq!(f.cmap_lookup(p, e, 0x10030), None);
        }
        // Unicode lookup prefers (3,10), then falls back to (3,1).
        assert_eq!(f.lookup_unicode(0x41), Some(1));
        assert_eq!(f.lookup_unicode(0x1F600), Some(4));
        assert_eq!(f.lookup_unicode(0x35), Some(6));
        assert_eq!(f.lookup_unicode(0x8140), None);
        assert_eq!(f.cmap_lookup(9, 9, 0x41), None);
    }

    #[test]
    fn post_and_name_tables() {
        let mut post = vec![0u8; 32];
        post[0..4].copy_from_slice(&0x0002_0000u32.to_be_bytes());
        be16(&mut post, 5);
        for idx in [0u16, 36, 258, 259, 258] {
            be16(&mut post, idx);
        }
        for s in ["foo", "bar"] {
            post.push(s.len() as u8);
            post.extend_from_slice(s.as_bytes());
        }
        let mut post25 = vec![0u8; 32];
        post25[0..4].copy_from_slice(&0x0002_5000u32.to_be_bytes());
        be16(&mut post25, 3);
        post25.extend_from_slice(&[0, 34, 2]);

        let strings: [(u16, u16, u16, u16, Vec<u8>); 4] = [
            (1, 0, 0, 1, b"Mac Fam\x80".to_vec()),
            (3, 1, 0x407, 1, "Deutsch".encode_utf16().flat_map(|u| u.to_be_bytes()).collect()),
            (3, 1, 0x409, 6, "PS-Name\0".encode_utf16().flat_map(|u| u.to_be_bytes()).collect()),
            (1, 0, 0, 4, b"Full".to_vec()),
        ];
        let mut name = Vec::new();
        be16(&mut name, 0);
        be16(&mut name, strings.len() as u16);
        be16(&mut name, (6 + 12 * strings.len()) as u16);
        let mut storage = Vec::new();
        for (p, e, l, id, s) in &strings {
            for v in [*p, *e, *l, *id, s.len() as u16, storage.len() as u16] {
                be16(&mut name, v);
            }
            storage.extend_from_slice(s);
        }
        name.extend_from_slice(&storage);

        let f = parse_vec(sfnt(&[(b"maxp", maxp(5)), (b"post", post), (b"name", name.clone())]));
        let names: Vec<Option<String>> = (0..6).map(|g| f.glyph_name(g)).collect();
        assert_eq!(
            names,
            [Some(".notdef"), Some("A"), Some("foo"), Some("bar"), Some("foo"), None].map(|s| s.map(String::from))
        );
        assert_eq!(f.glyph_by_name("foo"), Some(2));
        assert_eq!(f.glyph_by_name("bar"), Some(3));
        assert_eq!(f.glyph_by_name("A"), Some(1));
        assert_eq!(f.glyph_by_name("B"), None);
        // Windows (any language) beats Mac Roman; NULs are stripped.
        assert_eq!(f.family_name().as_deref(), Some("Deutsch"));
        assert_eq!(f.postscript_name().as_deref(), Some("PS-Name"));

        // Mac Roman decoding when only a Mac record exists.
        let mut mac_only = name.clone();
        mac_only[3] = 1;
        let f = parse_vec(sfnt(&[(b"post", post25), (b"name", mac_only)]));
        assert_eq!(f.family_name().as_deref(), Some("Mac FamÄ"));
        assert_eq!(f.postscript_name(), None);
        assert_eq!(f.glyph_name(1).as_deref(), Some("at"));
        assert_eq!(f.glyph_name(2).as_deref(), Some("exclam"));
        assert_eq!(f.glyph_by_name("at"), Some(1));
    }

    #[test]
    fn collection_and_header_errors() {
        let one = tt_font(&[vec![], square(0, 0, 10)], false, Some(0), Some(2));
        let two = tt_font(&[vec![], square(0, 0, 20), square(0, 0, 30)], true, Some(1), Some(3));
        let c: FontData = ttc(&[one.clone(), two]).into();
        let f0 = SfntFont::parse(c.clone(), 0).unwrap();
        let f1 = SfntFont::parse(c.clone(), 1).unwrap();
        assert_eq!(f0.num_glyphs(), 2);
        assert_eq!(f1.num_glyphs(), 3);
        assert_eq!(outline_bounds(&f1, 2).unwrap().max, [30.0, 30.0]);
        assert!(SfntFont::parse(c.clone(), 2).is_err());
        assert!(SfntFont::parse(one.clone().into(), 1).is_err());
        for bad in [&b""[..], b"\0\x01", b"\0\x01\0\0\0\0", b"ttcf\0\x01\0\0\0\0\0\x05", &[0x55u8; 64][..]] {
            assert!(SfntFont::parse(bad.into(), 0).is_err());
        }
        // 'true' and 'OTTO' magic numbers are accepted; unknown magic with
        // sane tables is tolerated.
        for magic in [*b"true", *b"OTTO", *b"\0\x02\0\0"] {
            let mut v = one.clone();
            v[0..4].copy_from_slice(&magic);
            assert_eq!(parse_vec(v).num_glyphs(), 2);
        }
    }

    // -------------------------------------------------------------------
    // Robustness
    // -------------------------------------------------------------------

    #[test]
    fn fuzz_synthetic() {
        let glyphs = vec![
            square(0, 0, 10),
            simple_glyph(&[&[(0, 0, false), (100, 0, true), (50, 50, false)], &[(1, 1, true), (2, 2, true)]]),
            composite(&[
                (ARGS_ARE_XY_VALUES | WE_HAVE_A_SCALE, 1, 10, 20, &[0x2000]),
                (0, 0, 2, 0, &[]),
                (ARGS_ARE_XY_VALUES, 2, 0, 0, &[]),
            ]),
        ];
        let mut post = vec![0u8; 32];
        post[0..4].copy_from_slice(&0x0002_0000u32.to_be_bytes());
        be16(&mut post, 3);
        for idx in [0u16, 258, 36] {
            be16(&mut post, idx);
        }
        post.extend_from_slice(b"\x03foo");
        let (glyf, loca) = glyf_loca(&glyphs, false);
        let cmap = cmap_table(&[
            (3, 1, cmap4(&[(0x41, 0x42, 1u16.wrapping_sub(0x41))], Some((0, vec![1, 2])))),
            (0, 3, cmap4(&[(0x30, 0x39, 0)], None)),
        ]);
        let mut hmtx = Vec::new();
        for v in [500u16, 0, 600, 0, 7] {
            be16(&mut hmtx, v);
        }
        let font = sfnt(&[
            (b"head", head(1000, [0, 0, 200, 200], 0)),
            (b"maxp", maxp(3)),
            (b"hhea", hhea(800, -200, 2)),
            (b"hmtx", hmtx),
            (b"cmap", cmap),
            (b"post", post),
            (b"loca", loca),
            (b"glyf", glyf),
        ]);
        let runs = fuzz_font(&font, 0, 3000, 0x1234_5678);
        let runs2 = fuzz_font(&ttc(&[font.clone(), font]), 1, 1000, 99);
        eprintln!("{} synthetic mutations", runs + runs2);
    }

    #[test]
    fn fuzz_system_fonts() {
        let fonts = [
            ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 300),
            ("/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf", 600),
            ("/usr/share/fonts/opentype/urw-base35/NimbusSans-Regular.otf", 600),
            ("/usr/share/fonts/opentype/urw-base35/StandardSymbolsPS.otf", 600),
            ("/usr/share/fonts/truetype/ubuntu/UbuntuMono[wght].ttf", 600),
        ];
        let mut total = 0;
        for (i, (path, rounds)) in fonts.iter().enumerate() {
            let Ok(data) = std::fs::read(path) else { continue };
            total += fuzz_font(&data, 0, *rounds, 0x9E37_79B9_7F4A_7C15 ^ i as u64);
        }
        eprintln!("{total} mutated system fonts exercised");
    }
}
