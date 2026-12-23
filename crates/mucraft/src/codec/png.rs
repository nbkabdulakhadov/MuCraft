//! Minimal, fast PNG encoder (8-bit gray, gray+alpha, RGB, RGBA).

use crate::codec::par_map;
use crate::filter::checksum::{adler32, adler32_combine, crc32, crc32_update};
use crate::filter::deflate::{deflate_part, zlib_header};
use crate::filter::predictor;

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32_update(crc32_update(0, kind), data);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Raw bytes per independently compressed part of an image.
const PART: usize = 1 << 19;

/// `channels`: 1 gray, 2 gray+alpha, 3 RGB, 4 RGBA; rows tightly packed.
///
/// The rows are filtered and compressed in parts, on all cores when the
/// image has more than one; the result does not depend on the core count.
pub fn encode_png(width: u32, height: u32, channels: u8, pixels: &[u8], level: u8) -> Vec<u8> {
    let bpp = channels.clamp(1, 4) as usize;
    encode(width, height, 8, [0, 4, 2, 6][bpp - 1], None, pixels, width as usize * bpp, bpp, level)
}

/// Samples as a PNG file holds them: `bits` for each, the colour type (0
/// gray, 2 RGB, 3 with a palette), and rows that start at whole bytes.
pub fn encode_rows(width: u32, height: u32, bits: u8, kind: u8, palette: Option<&[u8]>, rows: &[u8], level: u8) -> Vec<u8> {
    let n = if kind == 2 { 3 } else { 1 };
    let len = (width as usize * n * bits as usize).div_ceil(8);
    encode(width, height, bits, kind, palette, rows, len, (n * bits as usize).div_ceil(8), level)
}

/// A PNG file around data that is compressed already.
pub fn wrap(width: u32, height: u32, bits: u8, kind: u8, palette: Option<&[u8]>, data: &[u8]) -> Vec<u8> {
    let mut out = head(width, height, bits, kind, palette, data.len());
    chunk(&mut out, b"IDAT", data);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn head(width: u32, height: u32, bits: u8, kind: u8, palette: Option<&[u8]>, size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(size + 1024);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[bits, kind, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    if let Some(p) = palette {
        chunk(&mut out, b"PLTE", p);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn encode(width: u32, height: u32, bits: u8, kind: u8, palette: Option<&[u8]>, pixels: &[u8], row_len: usize, bpp: usize, level: u8) -> Vec<u8> {
    let parts = compress(row_len, height as usize, bpp, pixels, level, &|out, start| {
        // An IDAT chunk: length, type, data, CRC.
        if start {
            out.extend_from_slice(b"\0\0\0\0IDAT");
        } else {
            let len = out.len() as u32 - 8;
            out[..4].copy_from_slice(&len.to_be_bytes());
            let crc = crc32(&out[4..]);
            out.extend_from_slice(&crc.to_be_bytes());
        }
    });
    let mut out = head(width, height, bits, kind, palette, parts.0.iter().map(|p| p.len()).sum());
    parts.0.iter().for_each(|p| out.extend_from_slice(p));
    chunk(&mut out, b"IDAT", &parts.1.to_be_bytes());
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Pixels as the zlib stream of a PNG: rows with their filters, as PDF's
/// FlateDecode reads them with a PNG predictor.
pub fn flate_rows(width: usize, height: usize, bpp: usize, pixels: &[u8], level: u8) -> Vec<u8> {
    let (parts, sum) = compress(width * bpp, height, bpp, pixels, level, &|_, _| {});
    let mut out = parts.concat();
    out.extend_from_slice(&sum.to_be_bytes());
    out
}

/// Rows with the filter that looks best for each.
pub fn filter_all(pixels: &[u8], row_len: usize, bpp: usize) -> Vec<u8> {
    let rows = pixels.len() / row_len.max(1);
    let mut out = Vec::with_capacity((row_len + 1) * rows);
    filter_rows(pixels, row_len, bpp, 0, rows, &mut out);
    out
}

/// The parts of the zlib stream of an image, without the checksum, which
/// is returned beside them; `wrap` is called at the start and end of each.
fn compress(row_len: usize, rows: usize, bpp: usize, pixels: &[u8], level: u8, wrap: &(dyn Fn(&mut Vec<u8>, bool) + Sync)) -> (Vec<Vec<u8>>, u32) {
    let per = PART.div_ceil(row_len + 1).max(1);
    let starts: Vec<usize> = (0..rows.max(1)).step_by(per).collect();
    let parts = par_map(&starts, |&y0| {
        let y1 = (y0 + per).min(rows);
        let one = |flat: bool| {
            let mut filtered = Vec::with_capacity((row_len + 1) * (y1 - y0));
            if flat { plain_rows(pixels, row_len, y0, y1, &mut filtered) } else { filter_rows(pixels, row_len, bpp, y0, y1, &mut filtered) }
            let mut out = Vec::with_capacity(filtered.len() / 4 + 1024);
            wrap(&mut out, true);
            if y0 == 0 {
                out.extend_from_slice(&zlib_header(level));
            }
            // What is flat takes less time, and gains more.
            let mut out = deflate_part(&filtered, if flat && (2..5).contains(&level) { level + 2 } else { level }, out, y1 == rows);
            wrap(&mut out, false);
            (out, adler32(&filtered), filtered.len())
        };
        match busy(pixels.get(y0 * row_len..(y1 * row_len).min(pixels.len())).unwrap_or(&[]), row_len, bpp) {
            0..=20 => one(true),
            21..=60 => {
                let (a, b) = (one(true), one(false));
                if a.0.len() <= b.0.len() { a } else { b }
            }
            _ => one(false),
        }
    });
    let sum = parts.iter().fold(1, |s, p| adler32_combine(s, p.1, p.2));
    (parts.into_iter().map(|p| p.0).collect(), sum)
}

/// Of the bytes that are not as those of the pixel before, how many of 100
/// are only a little different: few in drawn pages, whose glyphs come again
/// and again, most in photographs.
fn busy(pixels: &[u8], row_len: usize, bpp: usize) -> usize {
    let (mut other, mut near) = (0usize, 0usize);
    for r in pixels.chunks_exact(row_len.max(1)).step_by(2) {
        for (a, b) in r.chunks(255).zip(r.get(bpp..).unwrap_or(&[]).chunks(255)) {
            let (mut o, mut n) = (0u8, 0u8);
            for (a, b) in a.iter().zip(b) {
                let d = a.wrapping_sub(*b);
                o += (d != 0) as u8;
                n += (d != 0 && d.wrapping_add(7) < 15) as u8;
            }
            other += o as usize;
            near += n as usize;
        }
    }
    near * 100 / other.max(1)
}

/// Rows as they are; those that are as the one above say so.
fn plain_rows(pixels: &[u8], row_len: usize, y0: usize, y1: usize, out: &mut Vec<u8>) {
    let zero = vec![0u8; row_len];
    let row = |y: usize| pixels.get(y * row_len..(y + 1) * row_len).unwrap_or(&zero);
    for y in y0..y1 {
        if y > 0 && row(y) == row(y - 1) {
            out.push(2);
            out.resize(out.len() + row_len, 0);
        } else {
            out.push(0);
            out.extend_from_slice(row(y));
        }
    }
}

/// Filters rows `y0..y1`, each with the filter whose output has the
/// smallest sum of absolute values (missing pixels count as zero).
fn filter_rows(pixels: &[u8], row_len: usize, bpp: usize, y0: usize, y1: usize, out: &mut Vec<u8>) {
    let zero = vec![0u8; row_len];
    let row = |y: usize| pixels.get(y * row_len..(y + 1) * row_len).unwrap_or(&zero);
    // Candidates: Sub, Up, Average, Paeth.
    let mut cand = [vec![0u8; row_len], vec![0u8; row_len], vec![0u8; row_len], vec![0u8; row_len]];
    for y in y0..y1 {
        let cur = row(y);
        let up = if y == 0 { &zero[..] } else { row(y - 1) };
        if cur == up {
            out.push(2);
            out.resize(out.len() + row_len, 0);
            continue;
        }
        let k = bpp.min(row_len);
        {
            let [sub, above, avg, paeth] = &mut cand;
            sub[..k].copy_from_slice(&cur[..k]);
            for ((o, &x), &a) in sub[k..].iter_mut().zip(&cur[k..]).zip(cur) {
                *o = x.wrapping_sub(a);
            }
            for ((o, &x), &b) in above.iter_mut().zip(cur).zip(up) {
                *o = x.wrapping_sub(b);
            }
            for i in 0..k {
                avg[i] = cur[i].wrapping_sub(up[i] / 2);
                paeth[i] = cur[i].wrapping_sub(up[i]);
            }
            for (((o, &x), &a), &b) in avg[k..].iter_mut().zip(&cur[k..]).zip(cur).zip(&up[k..]) {
                *o = x.wrapping_sub(((a as u16 + b as u16) / 2) as u8);
            }
            for ((((o, &x), &a), &b), &c) in paeth[k..].iter_mut().zip(&cur[k..]).zip(cur).zip(&up[k..]).zip(up) {
                let (a1, b1, c1) = (a as i16, b as i16, c as i16);
                let (pa, pb, pc) = ((b1 - c1).abs(), (a1 - c1).abs(), (a1 + b1 - 2 * c1).abs());
                let bc = if pb <= pc { b } else { c };
                *o = x.wrapping_sub(if pa <= pb.min(pc) { a } else { bc });
            }
        }
        let (mut best, mut best_score) = (0u8, score(cur));
        for (i, c) in cand.iter().enumerate() {
            let s = score(c);
            if s < best_score {
                (best, best_score) = (i as u8 + 1, s);
            }
        }
        out.push(best);
        out.extend_from_slice(if best == 0 { cur } else { &cand[best as usize - 1] });
    }
}

/// Sum of the bytes' absolute values, as signed numbers.
fn score(v: &[u8]) -> u64 {
    let mut blocks = v.chunks_exact(1024);
    let one = |b: &[u8]| b.iter().map(|&x| x.min(x.wrapping_neg()) as u32).sum::<u32>() as u64;
    let mut s: u64 = blocks.by_ref().map(one).sum();
    s += one(blocks.remainder());
    s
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
    let hint = if interlace == 0 { ((w as usize * bpp_bits).div_ceil(8) + 1).saturating_mul(h as usize) } else { 0 };
    let raw = crate::filter::flate_decode(&idat, hint).0;
    // Unfilter one (sub)image of size pw x ph starting at raw offset.
    let unfilter = |raw: &[u8], off: &mut usize, pw: usize, ph: usize| -> Vec<u8> {
        let stride = (pw * bpp_bits).div_ceil(8);
        let src = raw.get(*off..).unwrap_or(&[]);
        let len = (stride + 1) * ph;
        *off += len;
        let mut out = predictor::png(&src[..src.len().min(len)], bpp_bits.div_ceil(8).max(1), stride);
        out.resize(stride * ph, 0);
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
    if interlace == 0 && depth == 8 && ctype != 3 && trns.is_empty() {
        // Stored just as it is returned.
        let data = unfilter(&raw, &mut 0, w as usize, h as usize);
        return Some(PngImage { width: w, height: h, channels: out_ch as u8, data });
    }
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
        // Several parts, every filter, and equal rows.
        let (w, h) = (700u32, 900u32);
        for ch in 1..=4u8 {
            let mut x = 1u32;
            let px: Vec<u8> = (0..w * h * ch as u32)
                .map(|i| {
                    x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    let y = i / (w * ch as u32);
                    match y % 50 {
                        0..=9 => 255,
                        10..=19 => (i % (w * ch as u32) / 7) as u8,
                        20..=29 => ((y * 3) as u8).wrapping_add((x >> 30) as u8),
                        _ => (i / 5 + y) as u8 ^ (x >> 29) as u8,
                    }
                })
                .collect();
            let img = decode_png(&encode_png(w, h, ch, &px, 3)).unwrap();
            assert_eq!((img.width, img.height, img.channels), (w, h, ch));
            assert!(img.data == px, "{ch} channels");
        }
    }
}
