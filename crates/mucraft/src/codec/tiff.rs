//! Baseline TIFF decoder (all pages): strips and tiles; compression none,
//! LZW, Deflate, PackBits, CCITT G3/G4 and JPEG; predictor 2; 1–16 bit
//! gray (min-is-white/black), RGB, palette and CMYK, with extra alpha.

use super::ccitt;
use super::jpeg;
use super::{par_map, threads};
use crate::filter::lzw::lzw_decode_sized;

pub struct TiffImage {
    pub width: u32,
    pub height: u32,
    /// 1 gray, 2 gray+alpha, 3 RGB, 4 RGBA (8-bit, straight alpha).
    pub channels: u8,
    pub data: Vec<u8>,
}

struct Rd<'a> {
    d: &'a [u8],
    le: bool,
}

impl Rd<'_> {
    fn u16(&self, p: usize) -> Option<u32> {
        let b = self.d.get(p..p + 2)?;
        Some(if self.le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) } as u32)
    }
    fn u32(&self, p: usize) -> Option<u32> {
        let b = self.d.get(p..p + 4)?;
        Some(if self.le { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) })
    }
    /// Values of an IFD entry (types BYTE, SHORT, LONG).
    fn values(&self, entry: usize) -> Option<Vec<u32>> {
        let ty = self.u16(entry + 2)?;
        let count = self.u32(entry + 4)? as usize;
        let size = match ty {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 13 => 4,
            5 | 10 => 8,
            _ => return None,
        };
        if count > 1 << 24 {
            return None;
        }
        let total = size * count;
        let base = if total <= 4 { entry + 8 } else { self.u32(entry + 8)? as usize };
        (0..count)
            .map(|i| match size {
                1 => self.d.get(base + i).map(|&v| v as u32),
                2 => self.u16(base + 2 * i),
                4 => self.u32(base + 4 * i),
                _ => self.u32(base + 8 * i).zip(self.u32(base + 8 * i + 4)).map(|(n, d)| if d == 0 { 0 } else { n / d }),
            })
            .collect()
    }
}

/// Undoes horizontal differencing.
fn undo_difference<const N: usize>(row: &mut [u8]) {
    let mut a = [0u8; N];
    for p in row.chunks_exact_mut(N) {
        for k in 0..N {
            a[k] = a[k].wrapping_add(p[k]);
            p[k] = a[k];
        }
    }
}

fn packbits(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < input.len() {
        let n = input[i] as i8;
        i += 1;
        if n >= 0 {
            let k = n as usize + 1;
            out.extend_from_slice(&input[i..(i + k).min(input.len())]);
            i += k;
        } else if n != -128 {
            let k = (-(n as isize)) as usize + 1;
            if let Some(&b) = input.get(i) {
                out.extend(std::iter::repeat(b).take(k));
            }
            i += 1;
        }
    }
    out
}

fn reader(d: &[u8]) -> Option<Rd<'_>> {
    match d.get(..4)? {
        b"II*\0" => Some(Rd { d, le: true }),
        b"MM\0*" => Some(Rd { d, le: false }),
        _ => None,
    }
}

/// Where the directories of a file's pages are, without thumbnails.
pub fn pages(d: &[u8]) -> Vec<usize> {
    let Some(r) = reader(d) else { return Vec::new() };
    let mut all = Vec::new();
    let mut at = r.u32(4).unwrap_or(0) as usize;
    while at > 0 && all.len() < 10_000 && !all.iter().any(|a: &(usize, bool)| a.0 == at) {
        let Some(n) = r.u16(at) else { break };
        let small = (0..n as usize).map(|i| at + 2 + 12 * i).any(|e| r.u16(e) == Some(254) && r.values(e).is_some_and(|v| v.first().is_some_and(|v| v & 1 == 1)));
        all.push((at, small));
        at = r.u32(at + 2 + 12 * n as usize).unwrap_or(0) as usize;
    }
    let full: Vec<usize> = all.iter().filter(|a| !a.1).map(|a| a.0).collect();
    if full.is_empty() { all.iter().map(|a| a.0).collect() } else { full }
}

/// Orientation (1 to 8) and pixels to the inch in a directory of a TIFF
/// file, or of the same structure in other files.
pub fn placement(d: &[u8], ifd: Option<usize>) -> Option<(u8, Option<(f32, f32)>)> {
    let r = reader(d)?;
    let ifd = match ifd {
        Some(i) => i,
        None => r.u32(4)? as usize,
    };
    let (mut turn, mut unit, mut res) = (1, 2, [0f32; 2]);
    for e in (0..r.u16(ifd)? as usize).map(|i| ifd + 2 + 12 * i) {
        match r.u16(e)? {
            274 => turn = r.values(e)?.first().copied().filter(|v| (1..=8).contains(v)).unwrap_or(1) as u8,
            296 => unit = r.values(e)?.first().copied().unwrap_or(2),
            t @ (282 | 283) => {
                let at = r.u32(e + 8)? as usize;
                res[t as usize - 282] = r.u32(at)? as f32 / r.u32(at + 4)?.max(1) as f32;
            }
            _ => {}
        }
    }
    let k = if unit == 3 { 2.54 } else { 1.0 };
    Some((turn, (unit != 1 && res[0] > 0.0 && res[1] > 0.0).then_some((res[0] * k, res[1] * k))))
}

/// The first page.
pub fn decode(d: &[u8]) -> Option<TiffImage> {
    decode_page(d, reader(d)?.u32(4)? as usize)
}

/// The page whose directory is at `ifd`.
pub fn decode_page(d: &[u8], ifd: usize) -> Option<TiffImage> {
    let r = reader(d)?;
    let le = r.le;
    let n = r.u16(ifd)? as usize;
    let mut tags: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for i in 0..n.min(512) {
        let e = ifd + 2 + 12 * i;
        let tag = r.u16(e)?;
        if let Some(v) = r.values(e) {
            tags.insert(tag, v);
        }
    }
    let one = |t: u32, def: u32| tags.get(&t).and_then(|v| v.first().copied()).unwrap_or(def);
    let w = one(256, 0);
    let h = one(257, 0);
    if w == 0 || h == 0 || (w as u64 * h as u64) > 1 << 28 {
        return None;
    }
    let bps = one(258, 1);
    let comp = one(259, 1);
    let photo = one(262, 1);
    let spp = one(277, 1).clamp(1, 8);
    let least = match photo {
        2 | 6 => 3,
        5 => 4,
        _ => 1,
    };
    if !matches!(bps, 1 | 2 | 4 | 8 | 16) || spp < least {
        return None;
    }
    let planes = if one(284, 1) == 2 && spp > 1 { spp as usize } else { 1 };
    if planes > 1 && !matches!(bps, 8 | 16) {
        return None;
    }
    let predictor = one(317, 1);
    let extra = tags.get(&338).map(|v| v.len() as u32).unwrap_or(0);
    let fill_order = one(266, 1);
    let (offsets, counts, tw, th) = if let Some(o) = tags.get(&324) {
        (o.clone(), tags.get(&325).cloned().unwrap_or_default(), one(322, w), one(323, h))
    } else {
        (tags.get(&273).cloned().unwrap_or_default(), tags.get(&279).cloned().unwrap_or_default(), w, one(278, h).min(h))
    };
    let tiled = tags.contains_key(&324);
    let jpeg_tables = tags.get(&347).map(|v| v.iter().map(|&b| b as u8).collect::<Vec<u8>>());
    // The raster of the strips or tiles `offsets`, whose pixels have `spp`
    // samples: all of them, or one when planes are stored separately.
    let raster = |offsets: &[u32], counts: &[u32], spp: u32| -> Option<Vec<u8>> {
        let bits_px = (bps * spp) as usize;
        let row_bytes = |pw: u32| (pw as usize * bits_px).div_ceil(8);
        let full_stride = row_bytes(w);
        let tiles_across = if tiled { w.div_ceil(tw.max(1)) } else { 1 };
        // Decodes strip or tile `i` of `pw` x `ph` pixels.
        let piece = |i: usize, pw: u32, ph: u32| -> Option<Vec<u8>> {
            let off = offsets[i] as usize;
            // Some writers leave the sizes out: up to the end then.
            let len = counts.get(i).map_or(d.len(), |&c| c as usize);
            let src = d.get(off..off.saturating_add(len).min(d.len()))?;
            let expected = row_bytes(pw) * ph as usize;
            let flipped: Vec<u8>;
            let src = if fill_order == 2 {
                flipped = src.iter().map(|b| b.reverse_bits()).collect();
                &flipped[..]
            } else {
                src
            };
            let mut dec = match comp {
                1 => src.to_vec(),
                5 => lzw_decode_sized(src, true, expected).0,
                8 | 32946 => crate::filter::flate_decode(src, expected).0,
                32773 => packbits(src),
                2 | 3 | 4 => {
                    let k = match comp {
                        4 => -1,
                        3 if one(292, 0) & 1 != 0 => 1,
                        _ => 0,
                    };
                    let p = ccitt::CcittParams {
                        k,
                        end_of_line: false,
                        encoded_byte_align: comp == 2,
                        columns: pw,
                        rows: ph,
                        end_of_block: false,
                        black_is_1: true,
                        damaged_rows_before_error: 0,
                    };
                    ccitt::decode(src, &p).0
                }
                7 => {
                    let mut j = Vec::new();
                    if let Some(t) = &jpeg_tables {
                        j.extend_from_slice(&t[..t.len().saturating_sub(2)]);
                        j.extend_from_slice(src.get(2..).unwrap_or(&[]));
                    } else {
                        j.extend_from_slice(src);
                    }
                    let ct = if photo == 2 { Some(false) } else { None };
                    jpeg::decode(&j, &jpeg::DecodeOptions { color_transform: ct, scale_denom: 1, height: None }).ok()?.data
                }
                _ => return None,
            };
            if predictor == 2 && bps == 8 {
                for row in dec.chunks_mut(row_bytes(pw)) {
                    match spp {
                        1 => undo_difference::<1>(row),
                        3 => undo_difference::<3>(row),
                        4 => undo_difference::<4>(row),
                        _ => {
                            for x in spp as usize..row.len() {
                                row[x] = row[x].wrapping_add(row[x - spp as usize]);
                            }
                        }
                    }
                }
            }
            dec.resize(expected, 0);
            Some(dec)
        };
        let mut raw = vec![0u8; full_stride * h as usize];
        if tiled {
            if tw == 0 || th == 0 {
                return None;
            }
            let used: Vec<usize> = (0..offsets.len()).filter(|&i| (i as u32 / tiles_across).checked_mul(th).is_some_and(|y| y < h)).collect();
            let rb = row_bytes(tw);
            // A band of tiles at a time keeps the memory in use small.
            for band in used.chunks(tiles_across as usize * 8) {
                for (&i, dec) in band.iter().zip(par_map(band, |&i| piece(i, tw, th))) {
                    let dec = dec?;
                    let x = ((i as u32 % tiles_across) * tw) as usize * bits_px / 8;
                    let y0 = (i as u32 / tiles_across * th) as usize;
                    let n = rb.min(full_stride.saturating_sub(x));
                    for (y, row) in dec.chunks_exact(rb).enumerate().take(h as usize - y0) {
                        let o = (y0 + y) * full_stride + x;
                        raw[o..o + n].copy_from_slice(&row[..n]);
                    }
                }
            }
        } else {
            let th = th.max(1) as usize;
            let mut jobs: Vec<(usize, &mut [u8])> = raw.chunks_mut(full_stride * th).enumerate().take(offsets.len()).collect();
            let per = jobs.len().div_ceil(threads() * 4).max(1);
            let groups: Vec<std::sync::Mutex<&mut [(usize, &mut [u8])]>> = jobs.chunks_mut(per).map(std::sync::Mutex::new).collect();
            let done = par_map(&groups, |g| {
                g.lock().unwrap().iter_mut().try_for_each(|(i, out)| {
                    let dec = piece(*i, w, (out.len() / full_stride) as u32)?;
                    out.copy_from_slice(&dec);
                    Some(())
                })
            });
            if done.iter().any(|d| d.is_none()) {
                return None;
            }
        }
        Some(raw)
    };
    let per = offsets.len() / planes;
    let part = |p: usize| raster(&offsets[p * per..(p + 1) * per], counts.get(p * per..).unwrap_or(&[]), spp / planes as u32);
    let mut raw = part(0)?;
    if planes > 1 {
        // Interleave the samples.
        let b = bps as usize / 8;
        let mut all = vec![0u8; raw.len() * planes];
        for p in 0..planes {
            if p > 0 {
                raw = part(p)?;
            }
            for (o, v) in all.chunks_exact_mut(b * planes).zip(raw.chunks_exact(b)) {
                o[p * b..(p + 1) * b].copy_from_slice(v);
            }
        }
        raw = all;
    }
    let full_stride = raw.len() / h as usize;
    // Convert to 8-bit channels.
    // Colour samples per pixel in the file, and colour channels produced.
    let color_n = match photo {
        2 | 6 => 3,
        5 => 4,
        _ => 1,
    };
    let out_color = if matches!(photo, 2 | 3 | 5 | 6) { 3 } else { 1 };
    let has_alpha = extra > 0 && spp > color_n;
    let out_ch = out_color + has_alpha as usize;
    let palette = tags.get(&320).cloned();
    let maxv = ((1u32 << bps.min(16)) - 1).max(1);
    if bps == 8 && matches!(photo, 1 | 2) && spp as usize == out_ch {
        // Stored just as it is returned.
        return Some(TiffImage { width: w, height: h, channels: out_ch as u8, data: raw });
    }
    let mut out = vec![0u8; w as usize * h as usize * out_ch];
    for y in 0..h as usize {
        let row = &raw[y * full_stride..(y + 1) * full_stride];
        for x in 0..w as usize {
            let sample = |c: usize| -> u32 {
                let idx = x * spp as usize + c;
                match bps {
                    8 => row[idx] as u32,
                    16 => {
                        let v = if le { u16::from_le_bytes([row[idx * 2], row[idx * 2 + 1]]) } else { u16::from_be_bytes([row[idx * 2], row[idx * 2 + 1]]) };
                        v as u32
                    }
                    b => {
                        let bit = idx * b as usize;
                        ((row[bit / 8] >> (8 - b as usize - bit % 8)) as u32) & maxv
                    }
                }
            };
            let to8 = |v: u32| (v * 255 / maxv) as u8;
            let o = (y * w as usize + x) * out_ch;
            match photo {
                0 | 1 => {
                    let v = to8(sample(0));
                    out[o] = if photo == 0 { 255 - v } else { v };
                }
                3 => {
                    let i = sample(0) as usize;
                    let n = 1usize << bps.min(16);
                    if let Some(p) = &palette {
                        let c = |k: usize| (p.get(k * n + i).copied().unwrap_or(0) >> 8) as u8;
                        out[o] = c(0);
                        out[o + 1] = c(1);
                        out[o + 2] = c(2);
                    }
                }
                5 => {
                    let rgb = crate::render::colorspace::cmyk8_to_rgb8(to8(sample(0)), to8(sample(1)), to8(sample(2)), to8(sample(3)));
                    out[o..o + 3].copy_from_slice(&rgb);
                }
                _ if out_color == 1 => out[o] = to8(sample(0)),
                _ => {
                    for k in 0..3 {
                        out[o + k] = to8(sample(k));
                    }
                }
            }
            if has_alpha {
                out[o + out_ch - 1] = to8(sample(color_n as usize));
            }
        }
    }
    Some(TiffImage { width: w, height: h, channels: out_ch as u8, data: out })
}
