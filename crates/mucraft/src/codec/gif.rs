//! GIF (87a/89a) decoder: global and local colour tables, variable-width
//! LZW, interlacing, the graphic control extension (transparency,
//! disposal, delays), and animation frames composited on the logical
//! screen.

/// A decoded frame as composited on the logical screen.
pub struct Frame {
    /// RGBA, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
    /// Delay before the next frame, in hundredths of a second.
    pub delay: u16,
}

pub struct Gif {
    pub width: u32,
    pub height: u32,
    pub frames: Vec<Frame>,
}

const MAX_PIXELS: u64 = 1 << 28;

fn u16le(d: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*d.get(i)?, *d.get(i + 1)?]))
}

/// Concatenates data sub-blocks starting at `*p` (advancing past the
/// terminator).
fn sub_blocks(d: &[u8], p: &mut usize) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(&n) = d.get(*p) {
        *p += 1;
        if n == 0 {
            break;
        }
        let end = (*p + n as usize).min(d.len());
        out.extend_from_slice(&d[*p..end]);
        *p = end;
    }
    out
}

/// LZW decoding of `n` indices (GIF variant: LSB-first codes, early change
/// at 2^width).
fn lzw(data: &[u8], min_size: u8, n: usize) -> Vec<u8> {
    let min_size = min_size.clamp(2, 11) as u32;
    let clear = 1u32 << min_size;
    let eoi = clear + 1;
    let mut out = Vec::with_capacity(n);
    // Table: (prefix code, suffix byte, length).
    let mut prefix = vec![0u16; 4096];
    let mut suffix = vec![0u8; 4096];
    let mut length = vec![0u16; 4096];
    for i in 0..clear as usize {
        suffix[i] = i as u8;
        length[i] = 1;
    }
    let mut width = min_size + 1;
    let mut next = eoi + 1;
    let mut prev: Option<u32> = None;
    let (mut acc, mut bits) = (0u32, 0u32);
    let mut buf = Vec::new();
    let mut i = 0;
    while out.len() < n {
        while bits < width {
            let Some(&b) = data.get(i) else { break };
            acc |= (b as u32) << bits;
            bits += 8;
            i += 1;
        }
        if bits < width {
            break;
        }
        let code = acc & ((1 << width) - 1);
        acc >>= width;
        bits -= width;
        if code == clear {
            width = min_size + 1;
            next = eoi + 1;
            prev = None;
            continue;
        }
        if code == eoi {
            break;
        }
        let emit = |c: u32, buf: &mut Vec<u8>| {
            buf.clear();
            let mut c = c as usize;
            let len = length[c] as usize;
            buf.resize(len, 0);
            for k in (0..len).rev() {
                buf[k] = suffix[c];
                c = prefix[c] as usize;
            }
        };
        let first;
        if code < next && length[code as usize] > 0 {
            emit(code, &mut buf);
            first = buf[0];
        } else if code == next {
            let Some(p) = prev else { break };
            emit(p, &mut buf);
            first = buf[0];
            buf.push(first);
        } else {
            break;
        }
        out.extend_from_slice(&buf);
        if let Some(p) = prev {
            if next < 4096 {
                prefix[next as usize] = p as u16;
                suffix[next as usize] = first;
                length[next as usize] = length[p as usize] + 1;
                next += 1;
                if next == 1 << width && width < 12 {
                    width += 1;
                }
            }
        }
        prev = Some(code);
    }
    out.truncate(n);
    out.resize(n, 0);
    out
}

pub fn decode(d: &[u8]) -> Option<Gif> {
    if d.len() < 13 || !(d.starts_with(b"GIF87a") || d.starts_with(b"GIF89a")) {
        return None;
    }
    let (sw, sh) = (u16le(d, 6)? as u32, u16le(d, 8)? as u32);
    let flags = d[10];
    let bg_index = d[11] as usize;
    let mut p = 13;
    let read_table = |p: &mut usize, size_bits: u8| -> Option<Vec<[u8; 3]>> {
        let n = 2usize << (size_bits & 7);
        let t = d.get(*p..*p + n * 3)?;
        *p += n * 3;
        Some(t.chunks(3).map(|c| [c[0], c[1], c[2]]).collect())
    };
    let global = if flags & 0x80 != 0 { Some(read_table(&mut p, flags)?) } else { None };
    // A code of twelve bits stands for 4096 pixels at most.
    let most = MAX_PIXELS.min((1 << 24) + d.len() as u64 * 4096);
    // Images too large for the screen grow it.
    let mut frames = Vec::new();
    let (mut transparent, mut disposal, mut delay) = (None::<usize>, 0u8, 0u16);
    let (mut w, mut h) = (sw.max(1), sh.max(1));
    let mut canvas: Vec<u8> = Vec::new();
    let mut saved: Option<Vec<u8>> = None;
    let mut last: Option<(u32, u32, u32, u32, u8)> = None;
    while p < d.len() {
        match d[p] {
            0x21 => {
                let label = *d.get(p + 1)?;
                p += 2;
                if label == 0xF9 {
                    let b = sub_blocks(d, &mut p);
                    if b.len() >= 4 {
                        disposal = (b[0] >> 2) & 7;
                        delay = u16::from_le_bytes([b[1], b[2]]);
                        transparent = (b[0] & 1 != 0).then_some(b[3] as usize);
                    }
                } else {
                    sub_blocks(d, &mut p);
                }
            }
            0x2C => {
                let (x, y, fw, fh) = (u16le(d, p + 1)? as u32, u16le(d, p + 3)? as u32, u16le(d, p + 5)? as u32, u16le(d, p + 7)? as u32);
                let lf = *d.get(p + 9)?;
                p += 10;
                let local = if lf & 0x80 != 0 { Some(read_table(&mut p, lf)?) } else { None };
                let min_size = *d.get(p)?;
                p += 1;
                let data = sub_blocks(d, &mut p);
                if (fw as u64) * (fh as u64) > most {
                    return None;
                }
                if canvas.is_empty() {
                    w = w.max(x + fw);
                    h = h.max(y + fh);
                    if (w as u64) * (h as u64) > most {
                        return None;
                    }
                    canvas = vec![0u8; (w * h * 4) as usize];
                }
                // The previous frame's disposal.
                if let Some((lx, ly, lw, lh, ld)) = last {
                    match ld {
                        2 => {
                            for yy in ly..(ly + lh).min(h) {
                                for xx in lx..(lx + lw).min(w) {
                                    let o = ((yy * w + xx) * 4) as usize;
                                    canvas[o..o + 4].fill(0);
                                }
                            }
                        }
                        3 => {
                            if let Some(s) = saved.take() {
                                canvas = s;
                            }
                        }
                        _ => {}
                    }
                }
                if disposal == 3 {
                    saved = Some(canvas.clone());
                }
                let table = local.as_ref().or(global.as_ref())?;
                let idx = lzw(&data, min_size, (fw * fh) as usize);
                // Interlaced rows: 0,8,16…; 4,12…; 2,6…; 1,3….
                let rows: Vec<u32> = if lf & 0x40 != 0 {
                    let mut r = Vec::with_capacity(fh as usize);
                    for (start, step) in [(0, 8), (4, 8), (2, 4), (1, 2)] {
                        let mut k = start;
                        while k < fh {
                            r.push(k);
                            k += step;
                        }
                    }
                    r
                } else {
                    (0..fh).collect()
                };
                for (src_row, &row) in rows.iter().enumerate() {
                    let yy = y + row;
                    if yy >= h {
                        continue;
                    }
                    for col in 0..fw {
                        let xx = x + col;
                        if xx >= w {
                            continue;
                        }
                        let ci = idx[src_row * fw as usize + col as usize] as usize;
                        if Some(ci) == transparent {
                            continue;
                        }
                        let c = table.get(ci).copied().unwrap_or([0, 0, 0]);
                        let o = ((yy * w + xx) * 4) as usize;
                        canvas[o..o + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
                    }
                }
                frames.push(Frame { rgba: canvas.clone(), delay });
                last = Some((x, y, fw, fh, disposal));
                transparent = None;
                disposal = 0;
                delay = 0;
                if frames.len() >= 1000 {
                    break;
                }
            }
            0x3B => break,
            _ => break,
        }
    }
    let _ = bg_index;
    if frames.is_empty() {
        return None;
    }
    Some(Gif { width: w, height: h, frames })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LZW-encodes indices (GIF variant) for the tests.
    fn encode(idx: &[u8], min_size: u8) -> Vec<u8> {
        let clear = 1u32 << min_size;
        let mut out = Vec::new();
        let (mut acc, mut bits) = (0u32, 0u32);
        let mut put = |code: u32, width: u32, out: &mut Vec<u8>| {
            acc |= code << bits;
            bits += width;
            while bits >= 8 {
                out.push(acc as u8);
                acc >>= 8;
                bits -= 8;
            }
        };
        // Clear before every code keeps widths simple.
        for &i in idx {
            put(clear, min_size as u32 + 1, &mut out);
            put(i as u32, min_size as u32 + 1, &mut out);
        }
        put(clear + 1, min_size as u32 + 1, &mut out);
        if bits > 0 {
            out.push(acc as u8);
        }
        out
    }

    fn gif(frames: &[(u16, u16, u16, u16, Vec<u8>, Option<u8>, u8, bool)]) -> Vec<u8> {
        let mut d = b"GIF89a".to_vec();
        d.extend_from_slice(&4u16.to_le_bytes());
        d.extend_from_slice(&4u16.to_le_bytes());
        d.extend_from_slice(&[0x81, 0, 0]); // global table of 4 colours
        d.extend_from_slice(&[0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]);
        for (x, y, w, h, idx, tr, disp, inter) in frames {
            d.extend_from_slice(&[0x21, 0xF9, 4, (disp << 2) | tr.is_some() as u8, 10, 0, tr.unwrap_or(0), 0]);
            d.push(0x2C);
            for v in [x, y, w, h] {
                d.extend_from_slice(&v.to_le_bytes());
            }
            d.push(if *inter { 0x40 } else { 0 });
            d.push(2);
            let data = encode(idx, 2);
            for c in data.chunks(255) {
                d.push(c.len() as u8);
                d.extend_from_slice(c);
            }
            d.push(0);
        }
        d.push(0x3B);
        d
    }

    #[test]
    fn frames_transparency_disposal_interlace() {
        // Frame 1: full red, kept; frame 2: 2x2 green at (1,1), index 0 transparent,
        // restore to background afterwards; frame 3: one blue pixel.
        let f1 = (0, 0, 4, 4, vec![1; 16], None, 1, false);
        let f2 = (1, 1, 2, 2, vec![2, 0, 2, 2], Some(0), 2, false);
        let f3 = (0, 0, 1, 1, vec![3], None, 0, false);
        let g = decode(&gif(&[f1, f2, f3])).unwrap();
        assert_eq!((g.width, g.height, g.frames.len()), (4, 4, 3));
        let px = |f: &Frame, x: usize, y: usize| f.rgba[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4].to_vec();
        assert_eq!(px(&g.frames[0], 3, 3), vec![255, 0, 0, 255]);
        assert_eq!(px(&g.frames[1], 1, 1), vec![0, 255, 0, 255]);
        // The transparent pixel shows the red underneath.
        assert_eq!(px(&g.frames[1], 2, 1), vec![255, 0, 0, 255]);
        assert_eq!(g.frames[1].delay, 10);
        // Frame 2's area was cleared to the background (transparent).
        assert_eq!(px(&g.frames[2], 1, 1), vec![0, 0, 0, 0]);
        assert_eq!(px(&g.frames[2], 0, 0), vec![0, 0, 255, 255]);
        // Interlaced rows land in the right order.
        let rows: Vec<u8> = (0..16).map(|i| [1, 2, 3, 1][i / 4]).collect();
        let g = decode(&gif(&[(0, 0, 4, 4, rows, None, 0, true)])).unwrap();
        // Stored order 0,2,1,3 (pass 1: row 0; pass 3: row 2; pass 4: rows 1, 3).
        assert_eq!(px(&g.frames[0], 0, 0), vec![255, 0, 0, 255]);
        assert_eq!(px(&g.frames[0], 0, 2), vec![0, 255, 0, 255]);
        assert_eq!(px(&g.frames[0], 0, 1), vec![0, 0, 255, 255]);
        // Nobody has 144 million pixels in these few bytes.
        assert!(decode(&gif(&[(0, 0, 12_000, 12_000, vec![1], None, 0, false)])).is_none());
    }
}
