//! Plucker: pages of the web as paragraphs of text with functions (bytes
//! after a zero), and pictures as bitmaps of Palm OS.

use super::{u16_at, u32_at, unpack, Records};
use crate::error::Result;
use crate::formats::epub::Book;
use crate::formats::office::word::escape;
use crate::util::codepage;

const CSS: &str = "p { margin: 0 } hr { border: 0; border-top: 1px solid #000000; margin: 4px 0 } .s { font-size: 0.85em } .o { text-decoration: line-through }";

pub fn read(r: &Records) -> Result<Book> {
    let head = r.get(0);
    let zlib = u16_at(head, 2) != 1;
    let data = |d: &[u8]| -> Vec<u8> {
        if zlib {
            return crate::filter::inflate::zlib_decode(d, d.len() * 4).0;
        }
        let mut out = Vec::new();
        unpack(d, &mut out);
        out
    };
    let mut b = Book::new("Plucker", CSS);
    // Reserved records: the first page, and what is known of the whole.
    let (mut home, mut meta) = (0, 0);
    for i in 0..u16_at(head, 4) {
        match u16_at(head, 6 + 4 * i) {
            0 => home = u16_at(head, 8 + 4 * i),
            _ => meta = if r.get(i + 1).get(6) == Some(&10) { i + 1 } else { meta },
        }
    }
    let mut page = 1252;
    let all: Vec<&[u8]> = (1..r.len()).map(|i| r.get(i)).filter(|d| d.len() >= 8).collect();
    for d in all.iter().filter(|d| d[6] == 10 || meta > 0 && u16_at(d, 0) == meta) {
        let mut p = 10;
        while p + 4 <= d.len() {
            let (kind, n) = (u16_at(d, p), u16_at(d, p + 2) * 2);
            if kind == 1 {
                page = charset(u16_at(d, p + 4));
            }
            p += 4 + n;
        }
    }
    let mut pages: Vec<&[u8]> = all.iter().copied().filter(|d| d[6] <= 1).collect();
    pages.sort_by_key(|d| u16_at(d, 0) != home);
    for d in &pages {
        let name = format!("u{}.html", u16_at(d, 0));
        let n = u16_at(d, 2);
        let text = d.get(8 + 4 * n..).unwrap_or(&[]);
        let text = if d[6] == 1 { data(text) } else { text.to_vec() };
        let sizes: Vec<(usize, usize)> = (0..n).map(|i| (u16_at(d, 8 + 4 * i), u16_at(d, 10 + 4 * i))).collect();
        b.chapter(&name, &to_html(&text, &sizes, page, &pages));
    }
    for d in all.iter().filter(|d| matches!(d[6], 2 | 3)) {
        let pic = if d[6] == 3 { data(&d[8..]) } else { d[8..].to_vec() };
        if let Some(p) = bitmap(&pic) {
            b.files.insert(format!("i{}", u16_at(d, 0)), p);
        }
    }
    Ok(b)
}

/// A code page by the number of IANA.
fn charset(n: usize) -> u16 {
    match n {
        106 => 65001,
        2250..=2258 => n as u16 - 1000,
        5..=12 => 28588 + n as u16,
        17 => 932,
        38 => 949,
        113 | 2025 => 936,
        2026 => 950,
        2084 => 20866,
        _ => 1252,
    }
}

fn to_html(d: &[u8], sizes: &[(usize, usize)], page: u16, pages: &[&[u8]]) -> String {
    let mut html = String::from("<body>");
    let mut at = 0;
    // What paragraphs take over from those before them.
    let (mut align, mut margin) = ("left", (0u8, 0u8));
    let whole = [(d.len(), 0)];
    for (i, &(size, attrs)) in if sizes.is_empty() { &whole[..] } else { sizes }.iter().enumerate() {
        let para = d.get(at..(at + size).min(d.len())).unwrap_or(&[]);
        at += size;
        // Attributes: the space above, in pixels.
        let space = attrs & 7;
        let open = |align: &str, margin: (u8, u8), space: usize, id: Option<usize>| {
            let id = id.map_or(String::new(), |i| format!(" id=\"p{i}\""));
            format!("<p{id} align=\"{align}\" style=\"margin: {}px {}px 0 {}px\">", space * 2, margin.1, margin.0)
        };
        html.push_str(&open(align, margin, space, Some(i)));
        let mut spans: Vec<(u8, String, &str)> = Vec::new();
        let close = |html: &mut String, spans: &mut Vec<(u8, String, &str)>, code: u8| {
            if let Some(k) = spans.iter().rposition(|s| s.0 == code) {
                spans[k..].iter().rev().for_each(|s| html.push_str(s.2));
                spans.remove(k);
                spans[k..].iter().for_each(|s| html.push_str(&s.1));
            }
        };
        let add = |html: &mut String, spans: &mut Vec<(u8, String, &str)>, code: u8, start: String, end: &'static str| {
            html.push_str(&start);
            spans.push((code, start, end));
        };
        let mut p = 0;
        // Bytes that stand for a character that has just been given.
        let mut skip = 0;
        let mut empty = true;
        while p < para.len() {
            if para[p] != 0 {
                let n = para[p..].iter().position(|b| *b == 0).unwrap_or(para.len() - p);
                let text = &para[p..p + n];
                let hidden = skip.min(n);
                skip -= hidden;
                escape(&mut html, &codepage::decode(page, &text[hidden..]));
                empty &= n == hidden;
                p += n;
                continue;
            }
            let Some(&code) = para.get(p + 1) else { break };
            let n = (code & 7) as usize;
            let v = para.get(p + 2..p + 2 + n).unwrap_or(&[]);
            p += 2 + n;
            match (code, v.len()) {
                (0x0A, 2) | (0x0C, 4) => {
                    close(&mut html, &mut spans, b'a');
                    let to = u16_at(v, 0);
                    if pages.iter().any(|d| u16_at(d, 0) == to) {
                        let place = if n == 4 { format!("#p{}", u16_at(v, 2)) } else { String::new() };
                        add(&mut html, &mut spans, b'a', format!("<a href=\"u{to}.html{place}\">"), "</a>");
                    }
                }
                (0x08, _) => close(&mut html, &mut spans, b'a'),
                (0x11, 1) => {
                    close(&mut html, &mut spans, b'f');
                    let (start, end) = match v[0] {
                        k @ 1..=6 => (format!("<h{k} style=\"display: inline; margin: 0\">"), ["</h1>", "</h2>", "</h3>", "</h4>", "</h5>", "</h6>"][k as usize - 1]),
                        7 => ("<b>".into(), "</b>"),
                        8 => ("<tt>".into(), "</tt>"),
                        9 => ("<span class=\"s\">".into(), "</span>"),
                        10 => ("<sub>".into(), "</sub>"),
                        11 => ("<sup>".into(), "</sup>"),
                        _ => continue,
                    };
                    add(&mut html, &mut spans, b'f', start, end);
                }
                (0x1A, 2) | (0x5C, 4) => {
                    // The second is the picture in full.
                    html.push_str(&format!("<img src=\"i{}\"/>", u16_at(v, n - 2)));
                    empty = false;
                }
                (0x22, 2) | (0x29, 1) => {
                    if code == 0x22 {
                        margin = (v[0], v[1]);
                    } else {
                        align = ["left", "right", "center", "justify"][v[0] as usize & 3];
                    }
                    // It is said at the start of a line.
                    spans.iter().rev().for_each(|s| html.push_str(s.2));
                    let fresh = html.rfind("<p").filter(|_| html.ends_with("px\">"));
                    let new = open(align, margin, space, Some(i).filter(|_| fresh.is_some()));
                    match fresh {
                        Some(k) => html.truncate(k),
                        None => html.push_str("</p>"),
                    }
                    html.push_str(&new);
                    spans.iter().for_each(|s| html.push_str(&s.1));
                }
                (0x33, 3) => {
                    let wide = if v[2] == 0 { "100%".to_string() } else { format!("{}%", v[2].min(100)) };
                    html.push_str(&format!("<hr style=\"width: {wide}; border-top-width: {}px\"/>", v[0].clamp(1, 20)));
                    empty = false;
                }
                (0x38, _) => html.push_str("<br/>"),
                (0x40, _) => add(&mut html, &mut spans, b'i', "<i>".into(), "</i>"),
                (0x48, _) => close(&mut html, &mut spans, b'i'),
                (0x53, 3) => {
                    close(&mut html, &mut spans, b'c');
                    if v != [0; 3] {
                        add(&mut html, &mut spans, b'c', format!("<span style=\"color: #{:02x}{:02x}{:02x}\">", v[0], v[1], v[2]), "</span>");
                    }
                }
                (0x60, _) => add(&mut html, &mut spans, b'u', "<u>".into(), "</u>"),
                (0x68, _) => close(&mut html, &mut spans, b'u'),
                (0x70, _) => add(&mut html, &mut spans, b'o', "<span class=\"o\">".into(), "</span>"),
                (0x78, _) => close(&mut html, &mut spans, b'o'),
                (0x83, 3) | (0x85, 5) => {
                    skip = v[0] as usize;
                    let c = if n == 3 { u16_at(v, 1) } else { u32_at(v, 1) };
                    if let Some(c) = char::from_u32(c as u32).filter(|c| *c >= ' ') {
                        escape(&mut html, c.encode_utf8(&mut [0; 4]));
                        empty = false;
                    }
                }
                _ => {}
            }
        }
        spans.iter().rev().for_each(|s| html.push_str(s.2));
        html.push_str(if empty { "\u{A0}</p>" } else { "</p>" });
    }
    html
}

/// The palette of bitmaps with 256 colours.
fn system_color(i: u8) -> [u8; 3] {
    const REST: [[u8; 3]; 17] = [
        [17; 3], [34; 3], [68; 3], [85; 3], [119; 3], [136; 3], [170; 3], [187; 3], [221; 3], [238; 3], [192; 3], //
        [128, 0, 0], [128, 0, 128], [0, 128, 0], [0, 128, 128], [0; 3], [0; 3],
    ];
    if i >= 215 {
        return REST[(i as usize - 215).min(16)];
    }
    // Shades of red in two halves; blue changes slower than green.
    let (half, i) = (i / 108, i % 108);
    let red = [255u8, 204, 153, 102, 51, 0][(half * 3 + i / 6 % 3) as usize];
    [red, 255 - i % 6 * 51, 255 - i / 18 * 51]
}

/// A bitmap of Palm OS as a file that image readers know (PPM).
fn bitmap(d: &[u8]) -> Option<Vec<u8>> {
    let (w, h, stride, flags) = (u16_at(d, 0), u16_at(d, 2), u16_at(d, 4) & 0x3FFF, u16_at(d, 6));
    let (depth, version) = (*d.get(8)? as usize, *d.get(9)?);
    let depth = if version == 0 { 1 } else { depth };
    if w == 0 || h == 0 || w * h > 1 << 26 || !matches!(depth, 1 | 2 | 4 | 8 | 16) || stride * 8 < w * depth {
        return None;
    }
    let mut p = 16;
    let mut colors: Vec<[u8; 3]> = (0..1usize << depth.min(8))
        .map(|i| if depth == 8 { system_color(i as u8) } else { [255 - (i * 255 / ((1 << depth.min(8)) - 1)) as u8; 3] })
        .collect();
    if flags & 0x4000 != 0 {
        let n = u16_at(d, p);
        for e in d.get(p + 2..)?.chunks_exact(4).take(n) {
            if let Some(c) = colors.get_mut(e[0] as usize) {
                *c = [e[1], e[2], e[3]];
            }
        }
        p += 2 + 4 * n;
    }
    if depth == 16 {
        p += 8;
    }
    let rows = if flags & 0x8000 == 0 { d.get(p..)?.to_vec() } else { expand(d.get(p + 2 + 2 * (version >= 3) as usize..)?, d[13], stride, h, depth) };
    let clear = (flags & 0x2000 != 0).then_some(d[12]);
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    for y in 0..h {
        let row = rows.get(y * stride..).unwrap_or(&[]);
        for x in 0..w {
            let v = |i: usize| row.get(i).copied().unwrap_or(0);
            out.extend(if depth == 16 {
                let c = (v(2 * x) as u32) << 8 | v(2 * x + 1) as u32;
                let wide = |v: u32, max: u32| (v * 255 / max) as u8;
                [wide(c >> 11, 31), wide(c >> 5 & 63, 63), wide(c & 31, 31)]
            } else {
                let i = v(x * depth / 8) >> (8 - depth - x * depth % 8) & ((1u16 << depth) - 1) as u8;
                if clear == Some(i) { [255; 3] } else { colors[i as usize] }
            });
        }
    }
    Some(out)
}

/// The rows of a packed bitmap.
fn expand(d: &[u8], kind: u8, stride: usize, h: usize, depth: usize) -> Vec<u8> {
    let size = stride * h;
    let mut out = Vec::with_capacity(size);
    let mut p = 0;
    while out.len() < size && p < d.len() {
        let c = d[p] as usize;
        p += 1;
        match kind {
            // Only the bytes that differ from the row above.
            0 => {
                for i in 0..8.min(stride - out.len() % stride) {
                    let above = if out.len() >= stride { out[out.len() - stride] } else { 0 };
                    if c << i & 0x80 != 0 {
                        out.push(d.get(p).copied().unwrap_or(0));
                        p += 1;
                    } else {
                        out.push(above);
                    }
                }
            }
            1 => {
                out.extend(std::iter::repeat_n(d.get(p).copied().unwrap_or(0), c));
                p += 1;
            }
            _ => {
                let unit = if depth == 16 { 2 } else { 1 };
                let n = if c < 128 { (c + 1) * unit } else { unit };
                let run = d.get(p..(p + n).min(d.len())).unwrap_or(&[]);
                p += n;
                (0..if c > 128 { 257 - c } else { (c < 128) as usize }).for_each(|_| out.extend(run));
                if c == 128 {
                    p -= n;
                }
            }
        }
    }
    out.resize(size, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::super::tests::pages;

    #[test]
    fn plucked_page() {
        let head = vec![0, 1, 0, 2, 0, 1, 0, 0, 0, 2];
        let text = b"\0\x11\x01Title\0\x11\0Plain \0\x40slant\0\x48\0\x83\x01\x20\x14-\0\x0A\0\x03 next\0\x08";
        let mut page = vec![0, 2, 0, 2, 0, 0, 1, 0, 0, 11, 0, 0];
        page.extend([0, (text.len() - 11) as u8, 0, 3]);
        page.extend(crate::filter::flate_encode(text, 6));
        let mut other = vec![0, 3, 0, 1, 0, 0, 0, 0, 0, 6, 0, 0];
        other.extend(b"second");
        let p = pages(b"DataPlkr", &[head, other, page]);
        assert_eq!(p.len(), 2);
        assert!(p[0].starts_with("Title\nPlain slant\u{2014} next") && p[1].trim() == "second", "{p:?}");
    }

    #[test]
    fn bitmaps() {
        // Four pixels of two bits in two rows; the second as the first.
        let d = [0, 4, 0, 2, 0, 2, 0x80, 0, 2, 2, 0, 0, 0, 0, 0, 0, 0, 5, 0xC0, 0x1B, 0, 0];
        let p = super::bitmap(&d).unwrap();
        let row = [255, 255, 255, 170, 170, 170, 85, 85, 85, 0, 0, 0];
        assert_eq!(p[11..], [row, row].concat());
        assert_eq!(super::system_color(0), [255; 3]);
        assert_eq!(super::system_color(1), [255, 204, 255]);
    }
}
