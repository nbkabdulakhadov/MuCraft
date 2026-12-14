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
