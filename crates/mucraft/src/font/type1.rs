//! Adobe Type 1 font programs (PFA, PFB and PDF FontFile streams) with a
//! Type 1 charstring interpreter (Adobe Type 1 Font Format).

use super::cff::FontError;
use super::outline::OutlineSink;
use super::std_strings::STANDARD_ENCODING;
use std::ops::Range;

const EEXEC_R: u16 = 55665;
const CHARSTRING_R: u16 = 4330;

const C1: u16 = 52845;
const C2: u16 = 22719;

/// Deciphers `data` and leaves the first `skip` bytes out.
fn decrypt(data: &[u8], r: u16, skip: usize) -> Vec<u8> {
    let mut r = r;
    let mut out = vec![0; data.len()];
    let done = if cfg!(target_arch = "x86_64") { data.len() & !7 } else { 0 };
    #[cfg(target_arch = "x86_64")]
    {
        r = decrypt8(&data[..done], r, &mut out[..done]);
    }
    for (o, &c) in out[done..].iter_mut().zip(&data[done..]) {
        *o = c ^ (r >> 8) as u8;
        r = (c as u16).wrapping_add(r).wrapping_mul(C1).wrapping_add(C2);
    }
    if skip <= out.len() {
        out.drain(..skip);
    } else {
        out.clear();
    }
    out
}

/// Deciphers eight bytes at a time and returns the key after them.
///
/// The key is a linear recurrence, r′ = (c + r) · C1 + C2, so the eight keys
/// that follow a key are sums of powers of C1 times it and the bytes between,
/// which three steps of a running sum make.
#[cfg(target_arch = "x86_64")]
fn decrypt8(data: &[u8], r: u16, out: &mut [u8]) -> u16 {
    use std::arch::x86_64::*;
    const POWER: [u16; 9] = {
        let mut p = [1u16; 9];
        let mut i = 1;
        while i < 9 {
            p[i] = p[i - 1].wrapping_mul(C1);
            i += 1;
        }
        p
    };
    // What C2 has added to after each step.
    const ADDED: [u16; 8] = {
        let mut a = [C2; 8];
        let mut i = 1;
        while i < 8 {
            a[i] = a[i - 1].wrapping_mul(C1).wrapping_add(C2);
            i += 1;
        }
        a
    };
    let mut r = r;
    // SAFETY: SSE2 is part of x86-64; the chunks have eight bytes.
    unsafe {
        let p = |k: usize| _mm_set1_epi16(POWER[k] as i16);
        let (p1, p2, p4) = (p(1), p(2), p(4));
        let powers = _mm_loadu_si128(POWER[1..].as_ptr() as *const __m128i);
        let added = _mm_loadu_si128(ADDED.as_ptr() as *const __m128i);
        for (c, o) in data.chunks_exact(8).zip(out.chunks_exact_mut(8)) {
            let c = _mm_loadl_epi64(c.as_ptr() as *const __m128i);
            let w = _mm_unpacklo_epi8(c, _mm_setzero_si128());
            let v = _mm_add_epi16(w, _mm_mullo_epi16(_mm_slli_si128::<2>(w), p1));
            let v = _mm_add_epi16(v, _mm_mullo_epi16(_mm_slli_si128::<4>(v), p2));
            let v = _mm_add_epi16(v, _mm_mullo_epi16(_mm_slli_si128::<8>(v), p4));
            // The keys after each of the bytes.
            let first = _mm_mullo_epi16(_mm_set1_epi16(r as i16), powers);
            let keys = _mm_add_epi16(_mm_add_epi16(_mm_mullo_epi16(v, p1), added), first);
            let used = _mm_insert_epi16::<0>(_mm_slli_si128::<2>(keys), r as i32);
            let k = _mm_srli_epi16::<8>(used);
            _mm_storel_epi64(o.as_mut_ptr() as *mut __m128i, _mm_xor_si128(c, _mm_packus_epi16(k, k)));
            r = _mm_extract_epi16::<7>(keys) as u16;
        }
    }
    r
}

fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r' | b'\n' | 0x0c | 0)
}

fn is_delim(c: u8) -> bool {
    matches!(c, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn hexval(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= hay.len() || needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    // From one first byte to the next.
    let (first, last) = (needle[0], hay.len() - needle.len());
    let mut i = from;
    while i <= last {
        i += hay[i..=last].iter().position(|&c| c == first)?;
        if &hay[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Simple PostScript-ish tokenizer over (possibly binary-laden) text.
struct Tok<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Tok<'a> {
    fn skip_ws(&mut self) {
        while self.p < self.d.len() {
            let c = self.d[self.p];
            if is_ws(c) {
                self.p += 1;
            } else if c == b'%' {
                while self.p < self.d.len() && self.d[self.p] != b'\n' && self.d[self.p] != b'\r' {
                    self.p += 1;
                }
            } else {
                break;
            }
        }
    }

    /// Next token as raw bytes; names keep their leading '/'.
    fn next(&mut self) -> Option<&'a [u8]> {
        self.skip_ws();
        if self.p >= self.d.len() {
            return None;
        }
        let start = self.p;
        let c = self.d[self.p];
        if c == b'/' {
            self.p += 1;
            while self.p < self.d.len() && !is_ws(self.d[self.p]) && !is_delim(self.d[self.p]) {
                self.p += 1;
            }
        } else if c == b'(' {
            let mut depth = 0;
            while self.p < self.d.len() {
                match self.d[self.p] {
                    b'\\' => self.p += 1,
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            self.p += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                self.p += 1;
            }
        } else if is_delim(c) {
            self.p += 1;
        } else {
            while self.p < self.d.len() && !is_ws(self.d[self.p]) && !is_delim(self.d[self.p]) {
                self.p += 1;
            }
        }
        Some(&self.d[start..self.p.min(self.d.len())])
    }

    fn int(&mut self) -> Option<i64> {
        let t = self.next()?;
        std::str::from_utf8(t).ok()?.parse::<i64>().ok()
    }
}

pub struct Type1Font {
    matrix: [f32; 6],
    name: Option<String>,
    encoding: Vec<Option<String>>,
    /// The decrypted private part, which the following point into. Glyphs
    /// and subroutines are decrypted (with this many random bytes before
    /// them, unless negative) when they are run.
    private: Vec<u8>,
    len_iv: i64,
    /// Name and program of every glyph.
    glyphs: Vec<(Range<usize>, Range<usize>)>,
    /// The glyphs in the order of their names.
    by_name: Vec<u32>,
    subrs: Vec<Range<usize>>,
}

impl std::fmt::Debug for Type1Font {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Type1Font({:?}, {} glyphs)", self.name, self.glyphs.len())
    }
}

/// Splits a font program into (cleartext, encrypted binary portion).
fn split_program(data: &[u8]) -> Result<(Vec<u8>, Vec<u8>), FontError> {
    if data.len() >= 6 && data[0] == 0x80 && data[1] == 1 {
        // PFB segments.
        let mut clear = Vec::new();
        let mut bin = Vec::new();
        let mut p = 0usize;
        while p + 6 <= data.len() && data[p] == 0x80 {
            let kind = data[p + 1];
            if kind == 3 {
                break;
            }
            let len = u32::from_le_bytes([data[p + 2], data[p + 3], data[p + 4], data[p + 5]]) as usize;
            let s = p + 6;
            let e = s.saturating_add(len).min(data.len());
            match kind {
                1 => {
                    if bin.is_empty() {
                        clear.extend_from_slice(&data[s..e]);
                    }
                }
                2 => bin.extend_from_slice(&data[s..e]),
                _ => break,
            }
            p = e;
        }
        if bin.is_empty() {
            // ASCII-only PFB (hex eexec inside the text segment).
            return split_text(&clear);
        }
        return Ok((clear, bin));
    }
    split_text(data)
}

fn split_text(data: &[u8]) -> Result<(Vec<u8>, Vec<u8>), FontError> {
    let Some(e) = find(data, b"eexec", 0) else {
        return Err(FontError("no eexec section".into()));
    };
    let clear = data[..e].to_vec();
    let mut p = e + 5;
    // Hex or binary?
    let mut q = p;
    while q < data.len() && is_ws(data[q]) {
        q += 1;
    }
    let looks_hex = data.len() >= q + 4 && data[q..q + 4].iter().all(|&c| hexval(c).is_some());
    if looks_hex {
        let mut bin = Vec::with_capacity((data.len() - q) / 2);
        let mut hi: Option<u8> = None;
        for &c in &data[q..] {
            if let Some(v) = hexval(c) {
                match hi.take() {
                    Some(h) => bin.push(h << 4 | v),
                    None => hi = Some(v),
                }
            } else if !is_ws(c) {
                break;
            }
        }
        return Ok((clear, bin));
    }
    // Binary: skip the single end-of-line after "eexec".
    if data.get(p) == Some(&b'\r') {
        p += 1;
        if data.get(p) == Some(&b'\n') {
            p += 1;
        }
    } else if matches!(data.get(p), Some(&b'\n') | Some(&b' ') | Some(&b'\t')) {
        p += 1;
    }
    Ok((clear, data[p.min(data.len())..].to_vec()))
}

fn parse_matrix(clear: &[u8]) -> Option<[f32; 6]> {
    let p = find(clear, b"/FontMatrix", 0)?;
    let mut t = Tok { d: clear, p: p + 11 };
    let open = t.next()?;
    if open != b"[" && open != b"{" {
        return None;
    }
    let mut m = [0f32; 6];
    for v in m.iter_mut() {
        let tok = t.next()?;
        *v = std::str::from_utf8(tok).ok()?.parse::<f32>().ok()?;
    }
    if m.iter().all(|v| v.is_finite()) && (m[0] * m[3] - m[1] * m[2]).abs() > 1e-12 {
        Some(m)
    } else {
        None
    }
}

fn parse_name(clear: &[u8]) -> Option<String> {
    let p = find(clear, b"/FontName", 0)?;
    let mut t = Tok { d: clear, p: p + 9 };
    let n = t.next()?;
    if n.first() == Some(&b'/') {
        Some(String::from_utf8_lossy(&n[1..]).into_owned())
    } else {
        None
    }
}

fn parse_encoding(clear: &[u8]) -> Vec<Option<String>> {
    let standard = || STANDARD_ENCODING.iter().map(|n| n.map(|s| s.to_string())).collect::<Vec<_>>();
    let Some(p) = find(clear, b"/Encoding", 0) else { return standard() };
    let mut t = Tok { d: clear, p: p + 9 };
    let first = t.next();
    if first == Some(b"StandardEncoding") {
        return standard();
    }
    let mut enc: Vec<Option<String>> = vec![None; 256];
    // Collect "dup <code> /<name> put" until "def" (after the last put) or "readonly".
    let mut last: Vec<&[u8]> = Vec::new();
    let mut guard = 0;
    while let Some(tok) = t.next() {
        guard += 1;
        if guard > 100_000 {
            break;
        }
        if tok == b"put" && last.len() >= 3 && last[last.len() - 3] == b"dup" {
            let code = std::str::from_utf8(last[last.len() - 2]).ok().and_then(|s| s.parse::<i64>().ok());
            let name = last[last.len() - 1];
            if let (Some(c), Some(b'/')) = (code, name.first()) {
                if (0..256).contains(&c) {
                    enc[c as usize] = Some(String::from_utf8_lossy(&name[1..]).into_owned());
                }
            }
            last.clear();
            continue;
        }
        if tok == b"def" || tok == b"readonly" {
            if enc.iter().any(|e| e.is_some()) || tok == b"def" {
                break;
            }
        }
        last.push(tok);
        if last.len() > 8 {
            last.remove(0);
        }
    }
    enc
}

/// Reads `<len> <RD-token> <binary>` at the tokenizer position.
fn read_binary(t: &mut Tok, len: usize) -> Option<Range<usize>> {
    let _rd = t.next()?;
    // Exactly one space separates the RD token from the binary data.
    let s = t.p + 1;
    let e = s.checked_add(len)?;
    if e > t.d.len() {
        return None;
    }
    t.p = e;
    Some(s..e)
}

impl Type1Font {
    pub fn parse(data: &[u8]) -> Result<Type1Font, FontError> {
        let (clear, bin) = split_program(data)?;
        let private = decrypt(&bin, EEXEC_R, 4);
        let matrix = parse_matrix(&clear).unwrap_or([0.001, 0.0, 0.0, 0.001, 0.0, 0.0]);
        let name = parse_name(&clear);
        let encoding = parse_encoding(&clear);
        // lenIV
        let len_iv: i64 = match find(&private, b"/lenIV", 0) {
            Some(p) => Tok { d: &private, p: p + 6 }.int().unwrap_or(4),
            None => 4,
        };
        // Subrs
        let mut subrs: Vec<Range<usize>> = Vec::new();
        if let Some(p) = find(&private, b"/Subrs", 0) {
            let mut t = Tok { d: &private, p: p + 6 };
            let count = t.int().unwrap_or(0).clamp(0, 65536) as usize;
            subrs.resize(count, 0..0);
            let mut found = 0;
            let mut guard = 0;
            while found < count && guard < count * 8 + 16 {
                guard += 1;
                let Some(tok) = t.next() else { break };
                if tok == b"dup" {
                    let Some(idx) = t.int() else { break };
                    let Some(len) = t.int() else { break };
                    if len < 0 {
                        break;
                    }
                    let Some(b) = read_binary(&mut t, len as usize) else { break };
                    if (0..count as i64).contains(&idx) {
                        subrs[idx as usize] = b;
                    }
                    found += 1;
                } else if tok == b"/CharStrings" {
                    break;
                }
            }
        }
        // CharStrings
        let mut glyphs: Vec<(Range<usize>, Range<usize>)> = Vec::new();
        let start = find(&private, b"/CharStrings", 0).ok_or_else(|| FontError("no CharStrings".into()))?;
        let mut t = Tok { d: &private, p: start + 12 };
        let count = t.int().unwrap_or(0).clamp(0, 65536) as usize;
        let mut guard = 0usize;
        while glyphs.len() < count.max(1) * 2 && guard < 1_000_000 {
            guard += 1;
            let Some(tok) = t.next() else { break };
            if tok == b"end" && glyphs.len() >= count {
                break;
            }
            if tok.first() != Some(&b'/') || tok.len() < 2 {
                continue;
            }
            let save = t.p;
            let Some(len) = t.int() else {
                t.p = save;
                continue;
            };
            if len < 0 {
                continue;
            }
            let Some(b) = read_binary(&mut t, len as usize) else { break };
            glyphs.push((save - tok.len() + 1..save, b));
        }
        if glyphs.is_empty() {
            return Err(FontError("empty CharStrings".into()));
        }
        let mut by_name: Vec<u32> = (0..glyphs.len() as u32).collect();
        let key = |i: u32| &private[glyphs[i as usize].0.clone()];
        // Of two with the same name the later one counts.
        by_name.sort_by(|a, b| key(*a).cmp(key(*b)).then(b.cmp(a)));
        by_name.dedup_by(|a, b| key(*a) == key(*b));
        Ok(Type1Font { matrix, name, encoding, private, len_iv, glyphs, by_name, subrs })
    }

    /// A program in the private part, ready to run.
    fn program(&self, r: &Range<usize>) -> Vec<u8> {
        let cs = &self.private[r.clone()];
        if self.len_iv < 0 { cs.to_vec() } else { decrypt(cs, CHARSTRING_R, self.len_iv as usize) }
    }

    fn charstring(&self, name: &str) -> Option<Vec<u8>> {
        Some(self.program(&self.glyphs[self.glyph_index(name)? as usize].1))
    }

    /// The number of a glyph, in the order of the file.
    pub fn glyph_index(&self, name: &str) -> Option<u32> {
        let key = |i: &u32| &self.private[self.glyphs[*i as usize].0.clone()];
        self.by_name.binary_search_by(|i| key(i).cmp(name.as_bytes())).ok().map(|k| self.by_name[k])
    }

    pub fn glyph_name(&self, i: u32) -> Option<&str> {
        std::str::from_utf8(&self.private[self.glyphs.get(i as usize)?.0.clone()]).ok()
    }

    pub fn font_matrix(&self) -> [f32; 6] {
        self.matrix
    }

    pub fn font_name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub fn encoding(&self) -> [Option<String>; 256] {
        std::array::from_fn(|i| self.encoding.get(i).cloned().flatten())
    }

    pub fn glyph_names(&self) -> Vec<String> {
        self.glyphs.iter().map(|g| String::from_utf8_lossy(&self.private[g.0.clone()]).into_owned()).collect()
    }

    pub fn has_glyph(&self, name: &str) -> bool {
        self.glyph_index(name).is_some()
    }

    pub fn advance_width(&self, name: &str) -> Option<f32> {
        self.advance_width_of(self.glyph_index(name)?)
    }

    /// The same by the number of the glyph.
    pub fn advance_width_of(&self, glyph: u32) -> Option<f32> {
        let cs = self.program(&self.glyphs.get(glyph as usize)?.1);
        let mut sink = NullSink;
        let mut it = T1::new(self, &mut sink);
        it.width_only = true;
        it.run(&cs, 0);
        it.width_set.then_some(it.width)
    }

    pub fn glyph_outline(&self, name: &str, sink: &mut dyn OutlineSink) -> bool {
        let Some(cs) = self.charstring(name) else { return false };
        let mut rec = Recorder { sink, any: false };
        let mut it = T1::new(self, &mut rec);
        it.run(&cs, 0);
        it.close();
        rec.any
    }
}

struct NullSink;
impl OutlineSink for NullSink {
    fn move_to(&mut self, _: f32, _: f32) {}
    fn line_to(&mut self, _: f32, _: f32) {}
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {}
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
    fn close(&mut self) {}
}

struct Recorder<'a> {
    sink: &'a mut dyn OutlineSink,
    any: bool,
}
impl OutlineSink for Recorder<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.sink.move_to(x, y)
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.any = true;
        self.sink.line_to(x, y)
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.any = true;
        self.sink.quad_to(a, b, x, y)
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.any = true;
        self.sink.curve_to(a, b, c, d, x, y)
    }
    fn close(&mut self) {
        self.sink.close()
    }
}

const STACK: usize = 48;

struct T1<'a, 's> {
    font: &'a Type1Font,
    sink: &'s mut dyn OutlineSink,
    st: [f32; STACK],
    sp: usize,
    ps: Vec<f32>,
    x: f32,
    y: f32,
    ox: f32,
    oy: f32,
    open: bool,
    width: f32,
    width_set: bool,
    /// Whether to stop at the width.
    width_only: bool,
    flex: Option<Vec<(f32, f32)>>,
    flex_start: (f32, f32),
    ended: bool,
    seac_depth: u32,
}

impl<'a, 's> T1<'a, 's> {
    fn new(font: &'a Type1Font, sink: &'s mut dyn OutlineSink) -> Self {
        T1 {
            font,
            sink,
            st: [0.0; STACK],
            sp: 0,
            ps: Vec::new(),
            x: 0.0,
            y: 0.0,
            ox: 0.0,
            oy: 0.0,
            open: false,
            width: 0.0,
            width_set: false,
            width_only: false,
            flex: None,
            flex_start: (0.0, 0.0),
            ended: false,
            seac_depth: 0,
        }
    }
}

impl<'a, 's> T1<'a, 's> {
    fn push(&mut self, v: f32) {
        if self.sp < STACK {
            self.st[self.sp] = v;
            self.sp += 1;
        }
    }

    fn pop(&mut self) -> f32 {
        if self.sp > 0 {
            self.sp -= 1;
            self.st[self.sp]
        } else {
            0.0
        }
    }

    fn arg(&self, i: usize) -> f32 {
        if i < self.sp {
            self.st[i]
        } else {
            0.0
        }
    }

    fn close(&mut self) {
        if self.open {
            self.sink.close();
            self.open = false;
        }
    }

    fn ensure_open(&mut self) {
        if !self.open {
            self.sink.move_to(self.x + self.ox, self.y + self.oy);
            self.open = true;
        }
    }

    fn line(&mut self, dx: f32, dy: f32) {
        self.ensure_open();
        self.x += dx;
        self.y += dy;
        self.sink.line_to(self.x + self.ox, self.y + self.oy);
    }

    fn curve(&mut self, d: [f32; 6]) {
        self.ensure_open();
        let x1 = self.x + d[0];
        let y1 = self.y + d[1];
        let x2 = x1 + d[2];
        let y2 = y1 + d[3];
        self.x = x2 + d[4];
        self.y = y2 + d[5];
        let (ox, oy) = (self.ox, self.oy);
        self.sink.curve_to(x1 + ox, y1 + oy, x2 + ox, y2 + oy, self.x + ox, self.y + oy);
    }

    fn moveto(&mut self, dx: f32, dy: f32) {
        self.x += dx;
        self.y += dy;
        if self.flex.is_some() {
            return;
        }
        self.close();
        self.sink.move_to(self.x + self.ox, self.y + self.oy);
        self.open = true;
    }

    fn run(&mut self, cs: &[u8], depth: u32) {
        if depth > 10 || self.ended {
            return;
        }
        let mut i = 0usize;
        while i < cs.len() && !self.ended {
            let v = cs[i];
            i += 1;
            match v {
                32..=246 => self.push(v as f32 - 139.0),
                247..=250 => {
                    let w = *cs.get(i).unwrap_or(&0) as f32;
                    i += 1;
                    self.push((v as f32 - 247.0) * 256.0 + w + 108.0);
                }
                251..=254 => {
                    let w = *cs.get(i).unwrap_or(&0) as f32;
                    i += 1;
                    self.push(-(v as f32 - 251.0) * 256.0 - w - 108.0);
                }
                255 => {
                    if i + 4 > cs.len() {
                        return;
                    }
                    let n = i32::from_be_bytes([cs[i], cs[i + 1], cs[i + 2], cs[i + 3]]);
                    i += 4;
                    self.push(n as f32);
                }
                1 | 3 => self.sp = 0,       // hstem, vstem
                4 => {
                    let dy = self.arg(0);
                    self.moveto(0.0, dy);
                    self.sp = 0;
                }
                5 => {
                    let (dx, dy) = (self.arg(0), self.arg(1));
                    self.line(dx, dy);
                    self.sp = 0;
                }
                6 => {
                    let dx = self.arg(0);
                    self.line(dx, 0.0);
                    self.sp = 0;
                }
                7 => {
                    let dy = self.arg(0);
                    self.line(0.0, dy);
                    self.sp = 0;
                }
                8 => {
                    let d = [self.arg(0), self.arg(1), self.arg(2), self.arg(3), self.arg(4), self.arg(5)];
                    self.curve(d);
                    self.sp = 0;
                }
                9 => {
                    self.close();
                    self.sp = 0;
                }
                10 => {
                    let n = self.pop() as i64;
                    if n >= 0 && (n as usize) < self.font.subrs.len() {
                        let font = self.font;
                        self.run(&font.program(&font.subrs[n as usize]), depth + 1);
                    }
                }
                11 => return,
                13 => {
                    // hsbw
                    let sbx = self.arg(0);
                    let wx = self.arg(1);
                    self.x = sbx;
                    self.y = 0.0;
                    if !self.width_set {
                        self.width = wx;
                        self.width_set = true;
                    }
                    if self.width_only {
                        self.ended = true;
                        return;
                    }
                    self.sp = 0;
                }
                14 => {
                    self.close();
                    self.ended = true;
                    return;
                }
                21 => {
                    let (dx, dy) = (self.arg(0), self.arg(1));
                    self.moveto(dx, dy);
                    self.sp = 0;
                }
                22 => {
                    let dx = self.arg(0);
                    self.moveto(dx, 0.0);
                    self.sp = 0;
                }
                30 => {
                    let d = [0.0, self.arg(0), self.arg(1), self.arg(2), self.arg(3), 0.0];
                    self.curve(d);
                    self.sp = 0;
                }
                31 => {
                    let d = [self.arg(0), 0.0, self.arg(1), self.arg(2), 0.0, self.arg(3)];
                    self.curve(d);
                    self.sp = 0;
                }
                12 => {
                    let e = *cs.get(i).unwrap_or(&255);
                    i += 1;
                    self.escape(e, depth);
                }
                _ => self.sp = 0,
            }
        }
    }

    fn escape(&mut self, e: u8, depth: u32) {
        match e {
            0 | 1 | 2 => self.sp = 0, // dotsection, vstem3, hstem3
            6 => {
                // seac: asb adx ady bchar achar
                let (asb, adx, ady, bc, ac) = (self.arg(0), self.arg(1), self.arg(2), self.arg(3), self.arg(4));
                self.sp = 0;
                self.seac(asb, adx, ady, bc, ac);
                self.ended = true;
            }
            7 => {
                // sbw
                let (sbx, sby, wx) = (self.arg(0), self.arg(1), self.arg(2));
                self.x = sbx;
                self.y = sby;
                if !self.width_set {
                    self.width = wx;
                    self.width_set = true;
                }
                self.ended |= self.width_only;
                self.sp = 0;
            }
            12 => {
                let b = self.pop();
                let a = self.pop();
                self.push(if b != 0.0 { a / b } else { 0.0 });
            }
            16 => {
                let othersubr = self.pop() as i64;
                let n = (self.pop().max(0.0) as usize).min(self.sp);
                let mut args: Vec<f32> = self.st[self.sp - n..self.sp].to_vec();
                self.sp -= n;
                match othersubr {
                    0 => {
                        // End of flex.
                        if let Some(pts) = self.flex.take() {
                            if pts.len() >= 7 {
                                let p = &pts[pts.len() - 7..];
                                self.ensure_open_at_flex_start();
                                let (ox, oy) = (self.ox, self.oy);
                                self.sink.curve_to(p[1].0 + ox, p[1].1 + oy, p[2].0 + ox, p[2].1 + oy, p[3].0 + ox, p[3].1 + oy);
                                self.sink.curve_to(p[4].0 + ox, p[4].1 + oy, p[5].0 + ox, p[5].1 + oy, p[6].0 + ox, p[6].1 + oy);
                                self.x = p[6].0;
                                self.y = p[6].1;
                            }
                        }
                        // "pop pop setcurrentpoint" must yield the end point.
                        let (ex, ey) = if args.len() >= 3 { (args[1], args[2]) } else { (self.x, self.y) };
                        self.ps.clear();
                        self.ps.push(ey);
                        self.ps.push(ex);
                    }
                    1 => {
                        self.flex = Some(Vec::with_capacity(8));
                        self.flex_start = (self.x, self.y);
                    }
                    2 => {
                        if let Some(f) = self.flex.as_mut() {
                            f.push((self.x, self.y));
                        }
                    }
                    _ => {
                        args.reverse();
                        self.ps.clear();
                        self.ps.extend_from_slice(&args);
                    }
                }
            }
            17 => {
                let v = self.ps.pop().unwrap_or(0.0);
                self.push(v);
            }
            33 => {
                let (x, y) = (self.arg(0), self.arg(1));
                self.x = x;
                self.y = y;
                self.sp = 0;
            }
            _ => self.sp = 0,
        }
        let _ = depth;
    }

    fn ensure_open_at_flex_start(&mut self) {
        if !self.open {
            let (x, y) = self.flex_start;
            self.sink.move_to(x + self.ox, y + self.oy);
            self.open = true;
        }
    }

    fn seac(&mut self, asb: f32, adx: f32, ady: f32, bc: f32, ac: f32) {
        if self.seac_depth > 0 {
            return;
        }
        let name = |c: f32| -> Option<&'static str> {
            if (0.0..=255.0).contains(&c) {
                STANDARD_ENCODING[c as usize]
            } else {
                None
            }
        };
        let (Some(bn), Some(an)) = (name(bc), name(ac)) else { return };
        let font = self.font;
        let width = self.width;
        let width_set = self.width_set;
        if let Some(cs) = &font.charstring(bn) {
            self.reset_glyph(0.0, 0.0);
            self.seac_depth = 1;
            self.run(cs, 1);
            self.close();
        }
        if let Some(cs) = &font.charstring(an) {
            self.reset_glyph(adx - asb, ady);
            self.seac_depth = 1;
            self.run(cs, 1);
            self.close();
        }
        self.ox = 0.0;
        self.oy = 0.0;
        self.width = width;
        self.width_set = width_set;
    }

    fn reset_glyph(&mut self, ox: f32, oy: f32) {
        self.close();
        self.sp = 0;
        self.ps.clear();
        self.x = 0.0;
        self.y = 0.0;
        self.ox = ox;
        self.oy = oy;
        self.flex = None;
        self.ended = false;
        // Keep the outer glyph's width.
        self.width_set = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decrypts_as_byte_by_byte() {
        for n in [0, 1, 7, 8, 9, 16, 300, 1001] {
            let data: Vec<u8> = (0..n as u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
            let mut r = EEXEC_R;
            let mut want = Vec::new();
            for &c in &data {
                want.push(c ^ (r >> 8) as u8);
                r = (c as u16).wrapping_add(r).wrapping_mul(52845).wrapping_add(22719);
            }
            assert_eq!(decrypt(&data, EEXEC_R, 0), want);
            assert_eq!(decrypt(&data, EEXEC_R, 4), want.get(4..).unwrap_or(&[]));
        }
    }
    use crate::font::outline::RecordingSink;

    fn afm_widths(path: &str) -> std::collections::HashMap<String, f32> {
        let mut m = std::collections::HashMap::new();
        let Ok(t) = std::fs::read_to_string(path) else { return m };
        for line in t.lines() {
            if !line.starts_with("C ") {
                continue;
            }
            let mut wx = None;
            let mut n = None;
            for part in line.split(';') {
                let f: Vec<&str> = part.split_whitespace().collect();
                if f.len() >= 2 && f[0] == "WX" {
                    wx = f[1].parse::<f32>().ok();
                }
                if f.len() >= 2 && f[0] == "N" {
                    n = Some(f[1].to_string());
                }
            }
            if let (Some(w), Some(n)) = (wx, n) {
                m.insert(n, w);
            }
        }
        m
    }

    #[test]
    fn urw_fonts_parse() {
        let dir = "/usr/share/fonts/type1/urw-base35";
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut n = 0;
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("t1") {
                continue;
            }
            let data = std::fs::read(&p).unwrap();
            let f = Type1Font::parse(&data).unwrap_or_else(|e| panic!("{p:?}: {e}"));
            n += 1;
            let widths = afm_widths(&p.with_extension("afm").to_string_lossy());
            let mut checked = 0;
            for (name, w) in widths.iter() {
                if let Some(aw) = f.advance_width(name) {
                    assert!((aw - w).abs() <= 1.0, "{p:?} {name}: {aw} vs {w}");
                    checked += 1;
                }
            }
            assert!(checked > 100 || widths.is_empty(), "{p:?}: {checked}");
            for g in ["A", "O", "a", "Aacute", "ccedilla"] {
                if f.has_glyph(g) {
                    let mut r = RecordingSink::default();
                    assert!(f.glyph_outline(g, &mut r), "{p:?} {g}");
                    assert!(r.segs.len() > 3);
                }
            }
        }
        assert!(n == 0 || n > 10);
    }

    #[test]
    fn fuzz_no_panic() {
        let Ok(data) = std::fs::read("/usr/share/fonts/type1/urw-base35/NimbusSans-Regular.t1") else { return };
        let mut seed = 12345u64;
        for k in 0..300 {
            let mut d = data.clone();
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let pos = (seed >> 33) as usize % d.len();
            if k % 2 == 0 {
                d.truncate(pos);
            } else {
                d[pos] ^= (seed >> 8) as u8 | 1;
            }
            if let Ok(f) = Type1Font::parse(&d) {
                for n in f.glyph_names().iter().take(50) {
                    let mut r = RecordingSink::default();
                    f.glyph_outline(n, &mut r);
                    f.advance_width(n);
                }
            }
        }
    }
}
