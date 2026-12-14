//! Baseline TIFF decoder (first image): strips and tiles; compression none,
//! LZW, Deflate, PackBits, CCITT G3/G4 and JPEG; predictor 2; 1–16 bit
//! gray (min-is-white/black), RGB, palette and CMYK, with extra alpha.

use super::ccitt;
use super::jpeg;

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

fn lzw_tiff(input: &[u8], expected: usize) -> Vec<u8> {
    // TIFF LZW: MSB-first codes, early change, 9..12 bits.
    let mut out = Vec::with_capacity(expected);
    let mut dict: Vec<Vec<u8>> = (0..256).map(|i| vec![i as u8]).collect();
    dict.push(vec![]);
    dict.push(vec![]);
    let mut width = 9;
    let mut bitpos = 0usize;
    let mut prev: Option<Vec<u8>> = None;
    let read = |pos: &mut usize, w: usize| -> Option<usize> {
        let mut v = 0usize;
        for _ in 0..w {
            let b = *input.get(*pos >> 3)?;
            v = (v << 1) | ((b >> (7 - (*pos & 7))) & 1) as usize;
            *pos += 1;
        }
        Some(v)
    };
    while let Some(code) = read(&mut bitpos, width) {
        if code == 257 {
            break;
        }
        if code == 256 {
            dict.truncate(258);
            width = 9;
            prev = None;
            continue;
        }
        let entry = if code < dict.len() {
            dict[code].clone()
        } else if let Some(p) = &prev {
            let mut e = p.clone();
            e.push(p[0]);
            e
        } else {
            break;
        };
        out.extend_from_slice(&entry);
        if let Some(p) = prev {
            let mut n = p;
            n.push(entry[0]);
            if dict.len() < 4096 {
                dict.push(n);
            }
        }
        prev = Some(entry);
        width = match dict.len() + 1 {
            n if n >= 2048 => 12,
            n if n >= 1024 => 11,
            n if n >= 512 => 10,
            _ => 9,
        };
        if out.len() > expected.max(1) * 2 + 1024 {
            break;
        }
    }
    out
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

pub fn decode(d: &[u8]) -> Option<TiffImage> {
    let le = match d.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let r = Rd { d, le };
    let ifd = r.u32(4)? as usize;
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
    let planar = one(284, 1);
    let predictor = one(317, 1);
    let extra = tags.get(&338).map(|v| v.len() as u32).unwrap_or(0);
    let fill_order = one(266, 1);
    let (offsets, counts, tw, th) = if let Some(o) = tags.get(&324) {
        (o.clone(), tags.get(&325).cloned().unwrap_or_default(), one(322, w), one(323, h))
    } else {
        (tags.get(&273).cloned().unwrap_or_default(), tags.get(&279).cloned().unwrap_or_default(), w, one(278, h).min(h))
    };
    let tiled = tags.contains_key(&324);
    let bits_px = (bps * spp) as usize;
    let row_bytes = |pw: u32| (pw as usize * bits_px).div_ceil(8);
    let full_stride = row_bytes(w);
    let mut raw = vec![0u8; full_stride * h as usize];
    let tiles_across = if tiled { w.div_ceil(tw) } else { 1 };
    let jpeg_tables = tags.get(&347).map(|v| v.iter().map(|&b| b as u8).collect::<Vec<u8>>());
    for (i, &off) in offsets.iter().enumerate() {
        let len = counts.get(i).copied().unwrap_or(0) as usize;
        let src = d.get(off as usize..(off as usize + len).min(d.len()))?;
        let (px0, py0, pw, ph) = if tiled {
            ((i as u32 % tiles_across) * tw, (i as u32 / tiles_across) * th, tw, th)
        } else {
            (0, i as u32 * th, w, th.min(h.saturating_sub(i as u32 * th)))
        };
        if py0 >= h || planar == 2 && !tiled && i as u32 * th >= h {
            continue;
        }
        let expected = row_bytes(pw) * ph as usize;
        let mut src_v = src.to_vec();
        if fill_order == 2 {
            for b in src_v.iter_mut() {
                *b = b.reverse_bits();
            }
        }
        let mut dec = match comp {
            1 => src_v,
            5 => lzw_tiff(&src_v, expected),
            8 | 32946 => crate::filter::flate_decode(&src_v, expected).0,
            32773 => packbits(&src_v),
            2 | 3 | 4 => {
                let k = match comp {
                    4 => -1,
                    3 => {
                        if one(292, 0) & 1 != 0 {
                            1
                        } else {
                            0
                        }
                    }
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
                ccitt::decode(&src_v, &p).0
            }
            7 => {
                let mut j = Vec::new();
                if let Some(t) = &jpeg_tables {
                    j.extend_from_slice(&t[..t.len().saturating_sub(2)]);
                    j.extend_from_slice(src_v.get(2..).unwrap_or(&[]));
                } else {
                    j = src_v;
                }
                let ct = if photo == 2 { Some(false) } else { None };
                let img = jpeg::decode(&j, &jpeg::DecodeOptions { color_transform: ct, scale_denom: 1 }).ok()?;
                img.data
            }
            _ => return None,
        };
        if predictor == 2 && bps == 8 {
            let rb = row_bytes(pw);
            let s = spp as usize;
            for row in dec.chunks_mut(rb) {
                for x in s..row.len() {
                    row[x] = row[x].wrapping_add(row[x - s]);
                }
            }
        }
        dec.resize(expected, 0);
        // Copy into the full raster.
        let rb = row_bytes(pw);
        for y in 0..ph as usize {
            let gy = py0 as usize + y;
            if gy >= h as usize {
                break;
            }
            let dst_off = gy * full_stride + (px0 as usize * bits_px) / 8;
            let n = rb.min(full_stride.saturating_sub((px0 as usize * bits_px) / 8));
            raw[dst_off..dst_off + n].copy_from_slice(&dec[y * rb..y * rb + n]);
        }
    }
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
