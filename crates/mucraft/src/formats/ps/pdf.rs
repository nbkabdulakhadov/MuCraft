//! The PDF file that the pages go into.

use crate::filter::flate_encode;

#[derive(Default)]
pub struct Pdf {
    objects: Vec<Option<Vec<u8>>>,
}

pub type Id = usize;

impl Pdf {
    pub fn alloc(&mut self) -> Id {
        self.objects.push(None);
        self.objects.len()
    }

    pub fn set(&mut self, id: Id, body: impl Into<Vec<u8>>) {
        self.objects[id - 1] = Some(body.into());
    }

    pub fn add(&mut self, body: impl Into<Vec<u8>>) -> Id {
        let id = self.alloc();
        self.set(id, body);
        id
    }

    pub fn set_stream(&mut self, id: Id, dict: &str, data: &[u8], pack: bool) {
        let packed = pack && data.len() > 40;
        let v = if packed { flate_encode(data, 6) } else { data.to_vec() };
        let mut o = format!("<<{dict}{}/Length {}>>\nstream\n", if packed { "/Filter/FlateDecode" } else { "" }, v.len()).into_bytes();
        o.extend(v);
        o.extend(b"\nendstream");
        self.set(id, o);
    }

    pub fn stream(&mut self, dict: &str, data: &[u8], pack: bool) -> Id {
        let id = self.alloc();
        self.set_stream(id, dict, data, pack);
        id
    }

    /// The whole file, with these objects as root and information.
    pub fn finish(self, root: Id, info: Id) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
        let mut places = Vec::with_capacity(self.objects.len());
        for (i, o) in self.objects.iter().enumerate() {
            places.push(out.len());
            out.extend(format!("{} 0 obj\n", i + 1).bytes());
            out.extend_from_slice(o.as_deref().unwrap_or(b"null"));
            out.extend(b"\nendobj\n");
        }
        let at = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", places.len() + 1).bytes());
        for p in &places {
            out.extend(format!("{p:010} 00000 n \n").bytes());
        }
        out.extend(format!("trailer\n<</Size {}/Root {root} 0 R/Info {info} 0 R>>\nstartxref\n{at}\n%%EOF\n", places.len() + 1).bytes());
        out
    }
}

/// A number with no more digits than it needs.
pub fn num(out: &mut Vec<u8>, v: f64, digits: usize) {
    let v = if v.is_finite() { v.clamp(-1e9, 1e9) } else { 0.0 };
    let r = v.round();
    if (v - r).abs() < 0.5 * 10f64.powi(-(digits as i32)) {
        out.extend((r as i64).to_string().bytes());
        return;
    }
    let t = format!("{v:.digits$}");
    let t = t.trim_end_matches('0').trim_end_matches('.');
    // Zero before the point says nothing.
    if let Some(r) = t.strip_prefix("0.") {
        out.push(b'.');
        out.extend(r.bytes());
    } else if let Some(r) = t.strip_prefix("-0.") {
        out.extend(b"-.");
        out.extend(r.bytes());
    } else {
        out.extend(t.bytes());
    }
}

pub fn nums(v: &[f64]) -> String {
    let mut o = Vec::new();
    for (i, v) in v.iter().enumerate() {
        if i > 0 {
            o.push(b' ');
        }
        num(&mut o, *v, 6);
    }
    String::from_utf8(o).unwrap_or_default()
}

/// A name with what is not allowed in it written as numbers.
pub fn name(n: &[u8]) -> String {
    let mut s = String::from("/");
    for c in n {
        if c.is_ascii_alphanumeric() || b"-_.+".contains(c) { s.push(*c as char) } else { s.push_str(&format!("#{c:02X}")) }
    }
    s
}
