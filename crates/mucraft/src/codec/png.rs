//! Minimal, fast PNG encoder (8-bit gray, gray+alpha, RGB, RGBA).

use crate::filter::checksum::crc32_update;
use crate::filter::deflate::zlib_encode;

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32_update(crc32_update(0, kind), data);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// `channels`: 1 gray, 2 gray+alpha, 3 RGB, 4 RGBA; rows tightly packed.
pub fn encode_png(width: u32, height: u32, channels: u8, pixels: &[u8], level: u8) -> Vec<u8> {
    let bpp = channels.clamp(1, 4) as usize;
    let row_len = width as usize * bpp;
    let mut filtered = Vec::with_capacity((row_len + 1) * height as usize);
    let zero = vec![0u8; row_len];
    let mut cand = [vec![0u8; row_len], vec![0u8; row_len], vec![0u8; row_len], vec![0u8; row_len], vec![0u8; row_len]];
    for y in 0..height as usize {
        let cur = pixels.get(y * row_len..(y + 1) * row_len).unwrap_or(&zero);
        let prev = if y == 0 { &zero[..] } else { pixels.get((y - 1) * row_len..y * row_len).unwrap_or(&zero) };
        // None, Sub, Up, Average, Paeth; pick the minimum sum of absolute values.
        for i in 0..row_len {
            let a = if i >= bpp { cur[i - bpp] } else { 0 };
            let b = prev[i];
            let c = if i >= bpp { prev[i - bpp] } else { 0 };
            let x = cur[i];
            cand[0][i] = x;
            cand[1][i] = x.wrapping_sub(a);
            cand[2][i] = x.wrapping_sub(b);
            cand[3][i] = x.wrapping_sub(((a as u16 + b as u16) / 2) as u8);
            let p = a as i16 + b as i16 - c as i16;
            let (pa, pb, pc) = ((p - a as i16).abs(), (p - b as i16).abs(), (p - c as i16).abs());
            let pred = if pa <= pb && pa <= pc {
                a
            } else if pb <= pc {
                b
            } else {
                c
            };
            cand[4][i] = x.wrapping_sub(pred);
        }
        let score = |v: &[u8]| -> u64 { v.iter().map(|&b| (b as i8).unsigned_abs() as u64).sum() };
        let mut best = 0;
        let mut best_score = u64::MAX;
        for (k, c) in cand.iter().enumerate() {
            let s = score(c);
            if s < best_score {
                best_score = s;
                best = k;
            }
        }
        filtered.push(best as u8);
        filtered.extend_from_slice(&cand[best]);
    }
    let mut out = Vec::with_capacity(filtered.len() / 2 + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8);
    ihdr.push(match bpp {
        1 => 0,
        2 => 4,
        3 => 2,
        _ => 6,
    });
    ihdr.extend_from_slice(&[0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    let z = zlib_encode(&filtered, level);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

// ---------------------------------------------------------------------------
// Decoder

/// A decoded PNG: 8-bit samples, `channels` 1 (gray), 2 (gray+alpha),
/// 3 (RGB) or 4 (RGBA).
pub struct PngImage {
    pub width: u32,
    pub height: u32,
    pub channels: u8,
    pub data: Vec<u8>,
}

/// Decodes a PNG (all colour types and bit depths, Adam7 interlacing,
/// palette transparency, tRNS colour keys).
pub fn decode_png(d: &[u8]) -> Option<PngImage> {
    if d.len() < 8 || &d[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut p = 8;
    let (mut w, mut h, mut depth, mut ctype, mut interlace) = (0u32, 0u32, 8u8, 0u8, 0u8);
    let mut idat = Vec::new();
    let mut plte: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    while p + 8 <= d.len() {
        let len = u32::from_be_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]) as usize;
        let ty = &d[p + 4..p + 8];
        let body = d.get(p + 8..(p + 8 + len).min(d.len()))?;
        match ty {
            b"IHDR" if body.len() >= 13 => {
                w = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
                h = u32::from_be_bytes([body[4], body[5], body[6], body[7]]);
                depth = body[8];
                ctype = body[9];
                interlace = body[12];
            }
            b"PLTE" => plte = body.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
            b"tRNS" => trns = body.to_vec(),
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        p += 12 + len;
    }
    if w == 0 || h == 0 || (w as u64 * h as u64) > 1 << 28 {
        return None;
    }
    let samples = match ctype {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    let valid = match ctype {
        0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
        3 => matches!(depth, 1 | 2 | 4 | 8),
        _ => matches!(depth, 8 | 16),
    };
    if !valid {
        return None;
    }
    let bpp_bits = samples * depth as usize;
    let raw = crate::filter::flate_decode(&idat, 0).0;
    // Unfilter one (sub)image of size pw x ph starting at raw offset.
    let unfilter = |raw: &[u8], off: &mut usize, pw: usize, ph: usize| -> Vec<u8> {
        let stride = (pw * bpp_bits).div_ceil(8);
        let bpp = bpp_bits.div_ceil(8).max(1);
        let mut out = vec![0u8; stride * ph];
        for y in 0..ph {
            let ft = *raw.get(*off).unwrap_or(&0);
            *off += 1;
            for x in 0..stride {
                let cur = *raw.get(*off + x).unwrap_or(&0);
                let a = if x >= bpp { out[y * stride + x - bpp] } else { 0 };
                let b = if y > 0 { out[(y - 1) * stride + x] } else { 0 };
                let c = if x >= bpp && y > 0 { out[(y - 1) * stride + x - bpp] } else { 0 };
                let v = match ft {
                    1 => cur.wrapping_add(a),
                    2 => cur.wrapping_add(b),
                    3 => cur.wrapping_add(((a as u16 + b as u16) / 2) as u8),
                    4 => {
                        let pp = a as i16 + b as i16 - c as i16;
                        let (pa, pb, pc) = ((pp - a as i16).abs(), (pp - b as i16).abs(), (pp - c as i16).abs());
                        cur.wrapping_add(if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c })
                    }
                    _ => cur,
                };
                out[y * stride + x] = v;
            }
            *off += stride;
        }
        out
    };
    // Expand packed samples of a row to 8-bit values.
    let sample = |row: &[u8], i: usize| -> u16 {
        match depth {
            16 => u16::from_be_bytes([row[i * 2], row[i * 2 + 1]]),
            8 => row[i] as u16,
            _ => {
                let bit = i * depth as usize;
                ((row[bit / 8] >> (8 - depth as usize - bit % 8)) & ((1 << depth) - 1)) as u16
            }
        }
    };
    let maxv = ((1u32 << depth) - 1) as u32;
    let to8 = |v: u16| -> u8 { if depth == 16 { (v >> 8) as u8 } else { (v as u32 * 255 / maxv.max(1)) as u8 } };
    let has_alpha = ctype == 4 || ctype == 6 || !trns.is_empty();
    let out_ch: usize = match (ctype, has_alpha) {
        (0, false) => 1,
        (0, true) | (4, _) => 2,
        (2, false) | (3, false) => 3,
        _ => 4,
    };
    let mut img = vec![0u8; w as usize * h as usize * out_ch];
    let mut put = |x: usize, y: usize, row: &[u8], i: usize| {
        let o = (y * w as usize + x) * out_ch;
        match ctype {
            0 => {
                let v = sample(row, i);
                img[o] = to8(v);
                if out_ch == 2 {
                    let key = if trns.len() >= 2 { u16::from_be_bytes([trns[0], trns[1]]) } else { u16::MAX };
                    img[o + 1] = if v == key { 0 } else { 255 };
                }
            }
            4 => {
                img[o] = to8(sample(row, i * 2));
                img[o + 1] = to8(sample(row, i * 2 + 1));
            }
            2 => {
                let (r, g, b) = (sample(row, i * 3), sample(row, i * 3 + 1), sample(row, i * 3 + 2));
                img[o] = to8(r);
                img[o + 1] = to8(g);
                img[o + 2] = to8(b);
                if out_ch == 4 {
                    let k = |j: usize| if trns.len() >= j * 2 + 2 { u16::from_be_bytes([trns[j * 2], trns[j * 2 + 1]]) } else { u16::MAX };
                    img[o + 3] = if (r, g, b) == (k(0), k(1), k(2)) { 0 } else { 255 };
                }
            }
            3 => {
                let idx = sample(row, i) as usize;
                let c = plte.get(idx).copied().unwrap_or([0, 0, 0]);
                img[o..o + 3].copy_from_slice(&c);
                if out_ch == 4 {
                    img[o + 3] = *trns.get(idx).unwrap_or(&255);
                }
            }
            _ => {
                for k in 0..4 {
                    img[o + k] = to8(sample(row, i * 4 + k));
                }
            }
        }
    };
    let mut off = 0usize;
    if interlace == 0 {
        let pix = unfilter(&raw, &mut off, w as usize, h as usize);
        let stride = (w as usize * bpp_bits).div_ceil(8);
        for y in 0..h as usize {
            let row = &pix[y * stride..(y + 1) * stride];
            for x in 0..w as usize {
                put(x, y, row, x);
            }
        }
    } else {
        const PASSES: [(usize, usize, usize, usize); 7] = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)];
        for (x0, y0, dx, dy) in PASSES {
            let pw = (w as usize + dx - 1 - x0) / dx;
            let ph = (h as usize + dy - 1 - y0) / dy;
            if pw == 0 || ph == 0 {
                continue;
            }
            let pix = unfilter(&raw, &mut off, pw, ph);
            let stride = (pw * bpp_bits).div_ceil(8);
            for py in 0..ph {
                let row = &pix[py * stride..(py + 1) * stride];
                for px in 0..pw {
                    put(x0 + px * dx, y0 + py * dy, row, px);
                }
            }
        }
    }
    Some(PngImage { width: w, height: h, channels: out_ch as u8, data: img })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_roundtrip() {
        let (w, h) = (37u32, 23u32);
        let px: Vec<u8> = (0..w * h * 4).map(|i| (i * 7 % 251) as u8).collect();
        let png = encode_png(w, h, 4, &px, 6);
        let img = decode_png(&png).unwrap();
        assert_eq!((img.width, img.height, img.channels), (w, h, 4));
        assert!(img.data == px);
    }
}
