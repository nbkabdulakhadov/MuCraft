//! Writing documents of any kind as PDF.
//!
//! Pages are drawn with [`device::PdfDevice`] on all cores; the result does
//! not depend on their number. Fonts are embedded with the glyphs in use,
//! and with what they stand for, so that the text can be searched.

mod device;
mod image;
pub mod raster;
pub mod svg;
pub mod trace;

use crate::codec::par_map;
use crate::error::{Error, Result};
use crate::filter::flate_encode;
use crate::font::subset::{subset, FontFile};
use crate::formats::{AnyDocument, PagedDocument, Target};
use crate::geom::{Matrix, Rect};
use crate::pdf::object::{Dict, ObjRef, Object};
use crate::pdf::writer::{self, write_dict, write_obj, WriteOptions};
use crate::render::font::{FontProgram, PdfFont};
use crate::util::{Watch, STOPPED};
use device::{glyph_width, Content, PageContent, PdfDevice, State};
use image::{array, ImageObject, ImageStore};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;

/// Writes the given pages of a document as a PDF file. Pages of a PDF are
/// copied as they are.
pub fn write_pdf(doc: &AnyDocument, pages: &[usize], out: &mut dyn Write) -> Result<()> {
    write_pdf_watched(doc, pages, out, &|_, _| true)
}

/// The same; `watch` is told how many pages are done.
pub fn write_pdf_watched(doc: &AnyDocument, pages: &[usize], out: &mut dyn Write, watch: Watch) -> Result<()> {
    let stopped = || Error::Other(STOPPED.into());
    if !watch(0, pages.len()) {
        return Err(stopped());
    }
    match doc {
        AnyDocument::Pdf(d) => {
            let v = writer::clean(d, Some(pages), WriteOptions { compress: true, object_streams: true, ..Default::default() })?;
            if !watch(pages.len(), pages.len()) {
                return Err(stopped());
            }
            Ok(out.write_all(&v)?)
        }
        AnyDocument::Other(d) => {
            if let Some(&p) = pages.iter().find(|&&p| p >= d.page_count()) {
                return Err(Error::PageRange(p));
            }
            write_pages(d.as_ref(), pages, out, watch)
        }
    }
}

/// A file being written: streams at once, other objects at the end.
struct File<'a> {
    out: &'a mut dyn Write,
    at: u64,
    /// Type, and second and third field of each object's entry.
    xref: Vec<(u8, u64, u16)>,
    objects: Vec<(u32, Object)>,
}

impl File<'_> {
    fn put(&mut self, d: &[u8]) -> Result<()> {
        self.at += d.len() as u64;
        Ok(self.out.write_all(d)?)
    }

    fn alloc(&mut self) -> u32 {
        self.xref.push((0, 0, 65535));
        self.xref.len() as u32 - 1
    }

    fn set(&mut self, n: u32, o: Object) {
        self.objects.push((n, o));
    }

    fn add(&mut self, o: Object) -> Object {
        let n = self.alloc();
        self.set(n, o);
        reference(n)
    }

    /// Writes a stream whose data is already encoded.
    fn stream(&mut self, n: u32, d: &mut Dict, data: &[u8]) -> Result<()> {
        d.set(b"Length", Object::Int(data.len() as i64));
        self.xref[n as usize] = (1, self.at, 0);
        let mut head = format!("{n} 0 obj\n").into_bytes();
        write_dict(&mut head, d);
        head.extend_from_slice(b"\nstream\n");
        self.put(&head)?;
        self.put(data)?;
        self.put(b"\nendstream\nendobj\n")
    }

    /// Writes the other objects, packed, and the cross-reference stream.
    fn finish(mut self, root: Object, info: Option<Object>) -> Result<()> {
        let objects = std::mem::take(&mut self.objects);
        let chunks: Vec<&[(u32, Object)]> = objects.chunks(200).collect();
        let packed = par_map(&chunks, |c| {
            let (mut head, mut body) = (String::new(), Vec::new());
            for (n, o) in c.iter() {
                let _ = write!(head, "{n} {} ", body.len());
                write_obj(&mut body, o);
                body.push(b'\n');
            }
            let first = head.len();
            let mut all = head.into_bytes();
            all.extend(body);
            (first, flate_encode(&all, 6))
        });
        for (c, (first, data)) in chunks.iter().zip(packed) {
            let n = self.alloc();
            for (k, (o, _)) in c.iter().enumerate() {
                self.xref[*o as usize] = (2, n as u64, k as u16);
            }
            let mut d = dict([(b"Type", Object::name(b"ObjStm")), (b"N", Object::Int(c.len() as i64)), (b"First", Object::Int(first as i64)), (b"Filter", Object::name(b"FlateDecode"))]);
            self.stream(n, &mut d, &data)?;
        }
        let n = self.alloc();
        let at = self.at;
        self.xref[n as usize] = (1, at, 0);
        let width = (1..8).find(|b| at >> (8 * b) == 0).unwrap_or(8).max(4);
        let mut data = Vec::with_capacity(self.xref.len() * (width + 3));
        for (kind, a, b) in &self.xref {
            data.push(*kind);
            data.extend_from_slice(&a.to_be_bytes()[8 - width..]);
            data.extend_from_slice(&b.to_be_bytes());
        }
        let size = Object::Int(self.xref.len() as i64);
        let w = array([1, width as i64, 2].map(Object::Int));
        let mut d = dict([(b"Type", Object::name(b"XRef")), (b"Size", size), (b"W", w), (b"Root", root), (b"Filter", Object::name(b"FlateDecode"))]);
        if let Some(i) = info {
            d.set(b"Info", i);
        }
        let id = crate::crypt::md5(&data);
        d.set(b"ID", array([Object::string(&id), Object::string(&id)]));
        self.stream(n, &mut d, &flate_encode(&data, 6))?;
        self.put(format!("startxref\n{at}\n%%EOF\n").as_bytes())
    }
}

fn dict<const N: usize>(v: [(&[u8], Object); N]) -> Dict {
    let mut d = Dict::with_capacity(N);
    v.into_iter().for_each(|(k, o)| d.set(k, o));
    d
}

fn object(d: Dict) -> Object {
    Object::Dict(Arc::new(d))
}

fn reference(n: u32) -> Object {
    Object::Ref(ObjRef::new(n, 0))
}

fn rect(r: &Rect) -> Object {
    array([r.x0, r.y0, r.x1, r.y1].map(real))
}

fn real(v: f32) -> Object {
    Object::Real((v as f64 * 1000.0).round() / 1000.0)
}

/// A text string.
fn text(s: &str) -> Object {
    if s.is_ascii() {
        return Object::string(s.as_bytes());
    }
    let mut v = vec![0xFE, 0xFF];
    s.encode_utf16().for_each(|u| v.extend_from_slice(&u.to_be_bytes()));
    Object::string(&v)
}

/// A font of the file: which glyph each code is, and stands for.
struct Font {
    object: u32,
    font: Arc<PdfFont>,
    codes: Vec<Option<(u32, u32)>>,
    map: HashMap<(u32, u32), u16>,
}

/// Bytes that would need an escape in a string are not used in codes.
fn usable(code: usize) -> bool {
    let bad = |b: usize| matches!(b as u8, b'(' | b')' | b'\\' | b'\r');
    !bad(code >> 8) && !bad(code & 255)
}

impl Font {
    fn code(&mut self, gid: u32, text: u32) -> u16 {
        *self.map.entry((gid, text)).or_insert_with(|| {
            while !usable(self.codes.len()) {
                self.codes.push(None);
            }
            self.codes.push(Some((gid, text)));
            self.codes.len() as u16 - 1
        })
    }
}

struct Builder<'a> {
    file: File<'a>,
    fonts: Vec<Font>,
    /// The font of the file that each font's glyphs go to, by its id.
    current: HashMap<usize, usize>,
    images: HashMap<*const ImageObject, u32>,
    /// Held so that their addresses stay unique.
    held: Vec<Arc<ImageObject>>,
}

impl Builder<'_> {
    fn font(&mut self, f: &Arc<PdfFont>, more: usize) -> usize {
        let full = |i: &&usize| self.fonts[**i].codes.len() + more * 260 / 256 < 0xFF00;
        if let Some(&i) = self.current.get(&f.id).filter(full) {
            return i;
        }
        let object = self.file.alloc();
        self.fonts.push(Font { object, font: f.clone(), codes: vec![Some((0, 0))], map: HashMap::new() });
        self.current.insert(f.id, self.fonts.len() - 1);
        self.fonts.len() - 1
    }

    fn image(&mut self, o: &Arc<ImageObject>) -> Result<u32> {
        if let Some(&n) = self.images.get(&Arc::as_ptr(o)) {
            return Ok(n);
        }
        let n = self.image_stream(o)?;
        self.images.insert(Arc::as_ptr(o), n);
        self.held.push(o.clone());
        Ok(n)
    }

    fn image_stream(&mut self, o: &ImageObject) -> Result<u32> {
        let mut d = o.dict.clone();
        if let Some(m) = &o.mask {
            let m = self.image_stream(m)?;
            d.set(b"SMask", reference(m));
        }
        let n = self.file.alloc();
        self.file.stream(n, &mut d, &o.data)?;
        Ok(n)
    }
}

/// Puts the codes of its glyphs into a content stream.
fn encode(c: &mut Content, fonts: &mut [Font], local: &[usize]) {
    for g in &c.glyphs {
        let code = fonts[local[g.font as usize]].code(g.gid, g.text);
        c.data[g.at as usize..][..2].copy_from_slice(&code.to_be_bytes());
    }
}

fn blend_name(b: crate::raster::pixmap::BlendMode) -> Object {
    Object::name(format!("{b:?}").as_bytes())
}

fn write_pages(doc: &dyn PagedDocument, pages: &[usize], out: &mut dyn Write, watch: Watch) -> Result<()> {
    let store = ImageStore::default();
    let file = File { out, at: 0, xref: vec![(0, 0, 65535)], objects: Vec::new() };
    let mut b = Builder { file, fonts: Vec::new(), current: HashMap::new(), images: HashMap::new(), held: Vec::new() };
    b.file.put(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n")?;
    let tree = b.file.alloc();
    let numbers: Vec<u32> = pages.iter().map(|_| b.file.alloc()).collect();
    // The page object of a page of the document.
    let target: HashMap<usize, (u32, f32)> = pages.iter().zip(&numbers).map(|(&p, &n)| (p, (n, doc.page_size(p).1))).collect();
    let dest = |p: usize, y: f32| target.get(&p).map(|&(n, h)| array([reference(n), Object::name(b"XYZ"), Object::Null, real(h - y), Object::Null]));
    let work: Vec<(usize, u32)> = pages.iter().copied().zip(numbers.iter().copied()).collect();
    let (done, stop) = (AtomicUsize::new(0), AtomicBool::new(false));
    for part in work.chunks(128) {
        let drawn: Vec<PageContent> = par_map(part, |&(p, _)| {
            let (w, h) = doc.page_size(p);
            let mut dev = PdfDevice::new(&store, w, h);
            if !stop.load(Relaxed) {
                doc.run_page(p, &mut dev, &Matrix::new(1.0, 0.0, 0.0, -1.0, 0.0, h));
                if !watch(done.fetch_add(1, Relaxed) + 1, work.len()) {
                    stop.store(true, Relaxed);
                }
            }
            dev.finish()
        });
        if stop.load(Relaxed) {
            return Err(Error::Other(STOPPED.into()));
        }
        // Contents and shadings, compressed together afterwards.
        let mut streams: Vec<(u32, Dict, Vec<u8>)> = Vec::new();
        for (&(p, number), mut page) in part.iter().zip(drawn) {
            let mut uses = vec![0; page.fonts.len()];
            page.forms.iter().map(|f| &f.content).chain([&page.content]).flat_map(|c| &c.glyphs).for_each(|g| uses[g.font as usize] += 1);
            let fonts: Vec<usize> = page.fonts.iter().zip(uses).map(|(f, n)| b.font(f, n)).collect();
            encode(&mut page.content, &mut b.fonts, &fonts);
            let resources = b.file.alloc();
            let mut sections: [(&[u8], Dict); 4] = [(b"Font", Dict::new()), (b"XObject", Dict::new()), (b"ExtGState", Dict::new()), (b"Shading", Dict::new())];
            for (i, f) in fonts.iter().enumerate() {
                sections[0].1.set(format!("F{i}").as_bytes(), reference(b.fonts[*f].object));
            }
            for (i, o) in page.images.iter().enumerate() {
                let n = b.image(o)?;
                sections[1].1.set(format!("I{i}").as_bytes(), reference(n));
            }
            let mut forms = Vec::new();
            for (i, mut f) in page.forms.into_iter().enumerate() {
                encode(&mut f.content, &mut b.fonts, &fonts);
                let n = b.file.alloc();
                forms.push(n);
                sections[1].1.set(format!("X{i}").as_bytes(), reference(n));
                let mut group = dict([(b"S", Object::name(b"Transparency")), (b"CS", Object::name(b"DeviceRGB"))]);
                for (k, v) in [(&b"I"[..], f.isolated), (b"K", f.knockout)] {
                    if v {
                        group.set(k, Object::Bool(true));
                    }
                }
                let d = dict([(b"Type", Object::name(b"XObject")), (b"Subtype", Object::name(b"Form")), (b"BBox", rect(&f.bbox)), (b"Resources", reference(resources)), (b"Group", object(group))]);
                streams.push((n, d, f.content.data));
            }
            for (i, s) in page.states.iter().enumerate() {
                let d = match s {
                    State::Paint { alpha, blend } => dict([(b"ca", real(*alpha)), (b"CA", real(*alpha)), (b"BM", blend_name(*blend))]),
                    State::Mask { form, luminosity, backdrop, transfer } => {
                        let mut m = dict([(b"S", Object::name(if *luminosity { b"Luminosity" } else { b"Alpha" })), (b"G", reference(forms[*form]))]);
                        if *luminosity {
                            m.set(b"BC", array(backdrop.map(real)));
                        }
                        if let Some(t) = transfer {
                            let n = b.file.alloc();
                            let range = || array([Object::Int(0), Object::Int(1)]);
                            let d = dict([(b"FunctionType", Object::Int(0)), (b"Domain", range()), (b"Range", range()), (b"Size", array([Object::Int(256)])), (b"BitsPerSample", Object::Int(8))]);
                            streams.push((n, d, t.clone()));
                            m.set(b"TR", reference(n));
                        }
                        dict([(b"SMask", object(m))])
                    }
                };
                sections[2].1.set(format!("G{i}").as_bytes(), object(d));
            }
            for (i, (d, data)) in page.shadings.into_iter().enumerate() {
                let o = match data {
                    None => b.file.add(object(d)),
                    Some(v) => {
                        let n = b.file.alloc();
                        streams.push((n, d, v));
                        reference(n)
                    }
                };
                sections[3].1.set(format!("S{i}").as_bytes(), o);
            }
            let mut d = Dict::new();
            for (k, v) in sections {
                if !v.is_empty() {
                    d.set(k, object(v));
                }
            }
            b.file.set(resources, object(d));
            let contents = b.file.alloc();
            streams.push((contents, Dict::new(), page.content.data));
            let (w, h) = doc.page_size(p);
            let mut d = dict([(b"Type", Object::name(b"Page")), (b"Parent", reference(tree)), (b"MediaBox", rect(&Rect::new(0.0, 0.0, w, h))), (b"Resources", reference(resources)), (b"Contents", reference(contents))]);
            let mut annots = Vec::new();
            for l in doc.links(p) {
                let mut a = dict([(b"Type", Object::name(b"Annot")), (b"Subtype", Object::name(b"Link")), (b"Rect", rect(&Rect::new(l.rect.x0, h - l.rect.y1, l.rect.x1, h - l.rect.y0))), (b"Border", array([0; 3].map(Object::Int)))]);
                match &l.target {
                    Target::Uri(u) => a.set(b"A", object(dict([(b"S", Object::name(b"URI")), (b"URI", Object::string(u.as_bytes()))]))),
                    Target::Page(p, y) => match dest(*p, *y) {
                        Some(d) => a.set(b"Dest", d),
                        None => continue,
                    },
                }
                annots.push(b.file.add(object(a)));
            }
            for ((x, y), c) in doc.comments(p) {
                let y = (h - y).max(18.0);
                let mut a = dict([(b"Type", Object::name(b"Annot")), (b"Subtype", Object::name(b"Text")), (b"Rect", rect(&Rect::new(x, y - 18.0, x + 18.0, y))), (b"Contents", text(&c.text)), (b"Name", Object::name(b"Comment")), (b"F", Object::Int(28)), (b"C", array([1.0, 0.85, 0.3].map(Object::Real)))]);
                if !c.author.is_empty() {
                    a.set(b"T", text(&c.author));
                }
                let digits: String = c.date.chars().take(19).filter(|c| c.is_ascii_digit()).collect();
                if digits.len() >= 8 {
                    a.set(b"M", Object::string(format!("D:{digits}").as_bytes()));
                }
                annots.push(b.file.add(object(a)));
            }
            if !annots.is_empty() {
                d.set(b"Annots", array(annots));
            }
            if let Some(m) = doc.motion(p) {
                let mut t = dict([(b"Type", Object::name(b"Trans")), (b"S", Object::name(m.style.as_bytes())), (b"D", real(m.seconds))]);
                if let Some(l) = m.lines {
                    t.set(b"Dm", Object::name(l.as_bytes()));
                }
                if let Some(i) = m.inward {
                    t.set(b"M", Object::name(if i { b"I" } else { b"O" }));
                }
                if let Some(a) = m.angle {
                    t.set(b"Di", Object::Int(a));
                }
                d.set(b"Trans", object(t));
                if let Some(w) = m.wait {
                    d.set(b"Dur", real(w));
                }
            }
            b.file.set(number, object(d));
        }
        let packed = par_map(&streams, |(_, _, data)| flate_encode(data, 6));
        for ((n, mut d, _), z) in streams.into_iter().zip(packed) {
            d.set(b"Filter", Object::name(b"FlateDecode"));
            b.file.stream(n, &mut d, &z)?;
        }
    }
    let fonts = std::mem::take(&mut b.fonts);
    for (f, made) in fonts.iter().zip(par_map(&fonts, embed)) {
        put_font(&mut b.file, f, made)?;
    }
    let kids = array(numbers.iter().map(|&n| reference(n)));
    b.file.set(tree, object(dict([(b"Type", Object::name(b"Pages")), (b"Kids", kids), (b"Count", Object::Int(pages.len() as i64))])));
    let mut root = dict([(b"Type", Object::name(b"Catalog")), (b"Pages", reference(tree))]);
    if let Some(o) = outline(&mut b.file, doc, &dest) {
        root.set(b"Outlines", o);
    }
    let mut named: Vec<(Object, Object)> = doc.places().into_iter().filter_map(|(n, p, y)| Some((text(&n), dest(p, y)?))).collect();
    named.sort_by(|a, b| a.0.as_string().cmp(&b.0.as_string()));
    let named: Vec<Object> = named.into_iter().flat_map(|n| [n.0, n.1]).collect();
    if !named.is_empty() {
        let limits = array([named[0].clone(), named[named.len() - 2].clone()]);
        let tree = b.file.add(object(dict([(b"Kids", array([object(dict([(b"Limits", limits), (b"Names", array(named))]))]))])));
        root.set(b"Names", object(dict([(b"Dests", tree)])));
    }
    let i = doc.info();
    let mut info = dict([(b"Producer", text(concat!("MuCraft ", env!("CARGO_PKG_VERSION"))))]);
    for (k, v) in [(&b"Title"[..], i.title), (b"Author", i.author), (b"Subject", i.subject), (b"Keywords", i.keywords)] {
        if !v.trim().is_empty() {
            info.set(k, text(v.trim()));
        }
    }
    let root = b.file.add(object(root));
    let info = b.file.add(object(info));
    b.file.finish(root, Some(info))
}

/// The bookmarks: headings under the ones of a higher level before them.
fn outline(file: &mut File<'_>, doc: &dyn PagedDocument, dest: &dyn Fn(usize, f32) -> Option<Object>) -> Option<Object> {
    struct Node {
        n: u32,
        d: Dict,
        level: u8,
        kids: Vec<usize>,
        parent: Option<usize>,
    }
    let mut nodes: Vec<Node> = Vec::new();
    let mut top = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for h in doc.headings() {
        let Some(at) = dest(h.page, h.y) else { continue };
        while open.last().is_some_and(|&o| nodes[o].level >= h.level) {
            open.pop();
        }
        let i = nodes.len();
        let parent = open.last().copied();
        nodes.push(Node { n: file.alloc(), d: dict([(b"Title", text(&h.title)), (b"Dest", at)]), level: h.level, kids: Vec::new(), parent });
        match parent {
            Some(p) => nodes[p].kids.push(i),
            None => top.push(i),
        }
        open.push(i);
    }
    if top.is_empty() {
        return None;
    }
    let root = file.alloc();
    let numbers: Vec<u32> = nodes.iter().map(|n| n.n).collect();
    let link = |kids: &[usize], nodes: &mut Vec<Node>| {
        for (k, &i) in kids.iter().enumerate() {
            if k > 0 {
                nodes[i].d.set(b"Prev", reference(numbers[kids[k - 1]]));
            }
            if let Some(&n) = kids.get(k + 1) {
                nodes[i].d.set(b"Next", reference(numbers[n]));
            }
        }
        [(&b"First"[..], kids.first()), (b"Last", kids.last())].map(|(k, i)| (k, i.map(|&i| reference(numbers[i]))))
    };
    let ends = link(&top, &mut nodes);
    let mut d = dict([(b"Type", Object::name(b"Outlines")), (b"Count", Object::Int(top.len() as i64))]);
    ends.into_iter().for_each(|(k, v)| d.set(k, v.unwrap_or_default()));
    file.set(root, object(d));
    for i in 0..nodes.len() {
        let kids = std::mem::take(&mut nodes[i].kids);
        if !kids.is_empty() {
            for (k, v) in link(&kids, &mut nodes) {
                nodes[i].d.set(k, v.unwrap_or_default());
            }
            // Closed at first.
            nodes[i].d.set(b"Count", Object::Int(-(kids.len() as i64)));
        }
        let parent = nodes[i].parent.map_or(root, |p| numbers[p]);
        nodes[i].d.set(b"Parent", reference(parent));
        file.set(numbers[i], object(std::mem::take(&mut nodes[i].d)));
    }
    Some(reference(root))
}

/// The PostScript name of a font, marked as a subset.
fn font_name(f: &Font) -> String {
    let base = match f.font.program.as_deref() {
        Some(FontProgram::Sfnt(s) | FontProgram::OpenTypeCff(s, _)) => s.postscript_name().or_else(|| s.family_name()),
        Some(FontProgram::Type1(t)) => t.font.font_name().map(str::to_string),
        _ => None,
    };
    let mut h = f.codes.iter().flatten().fold(0xCBF2_9CE4u32, |h, (g, t)| (h ^ g ^ t << 9).wrapping_mul(0x0100_0193).rotate_left(5));
    let mut name: String = (0..6)
        .map(|_| {
            let c = (b'A' + (h % 26) as u8) as char;
            h = h / 26 ^ h << 7;
            c
        })
        .collect();
    name.push('+');
    let base: String = base.unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    name.push_str(if base.is_empty() { "Font" } else { &base });
    name
}

/// A font file made ready: its name, program and ToUnicode map.
fn embed(f: &Font) -> (String, FontFile, Vec<u8>, Vec<u8>) {
    let name = font_name(f);
    let gids: Vec<Option<u32>> = f.codes.iter().map(|c| c.map(|c| c.0)).collect();
    let file = f.font.program.as_ref().map_or(FontFile::Cff(Vec::new()), |p| subset(p, &name, &gids));
    let mut s = String::from("/CIDInit/ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo<</Registry(Adobe)/Ordering(UCS)/Supplement 0>>def\n/CMapName/Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000><FFFF>\nendcodespacerange\n");
    let chars: Vec<(usize, String)> = f
        .codes
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let c = c.as_ref()?.1;
            let t = match char::from_u32(c) {
                Some('\0') => return None,
                Some(c) => crate::formats::office::plain_char(c).to_string(),
                None => f.font.cluster_text(c)?.to_string(),
            };
            Some((i, t))
        })
        .collect();
    for part in chars.chunks(100) {
        let _ = writeln!(s, "{} beginbfchar", part.len());
        for (i, c) in part {
            let _ = write!(s, "<{i:04X}><");
            for u in c.encode_utf16() {
                let _ = write!(s, "{u:04X}");
            }
            s.push_str(">\n");
        }
        s.push_str("endbfchar\n");
    }
    s.push_str("endcmap\nCMapName currentdict/CMap defineresource pop\nend\nend\n");
    let packed = match &file {
        FontFile::TrueType(d) | FontFile::Cff(d) => flate_encode(d, 6),
    };
    (name, file, packed, flate_encode(s.as_bytes(), 6))
}

fn put_font(file: &mut File<'_>, f: &Font, (name, program, packed, unicode): (String, FontFile, Vec<u8>, Vec<u8>)) -> Result<()> {
    let flate = || Object::name(b"FlateDecode");
    let base = || Object::name(name.as_bytes());
    let stream = file.alloc();
    let (key, kind): (&[u8], &[u8]) = match &program {
        FontFile::TrueType(d) => {
            file.stream(stream, &mut dict([(b"Filter", flate()), (b"Length1", Object::Int(d.len() as i64))]), &packed)?;
            (b"FontFile2", b"CIDFontType2")
        }
        FontFile::Cff(_) => {
            file.stream(stream, &mut dict([(b"Filter", flate()), (b"Subtype", Object::name(b"CIDFontType0C"))]), &packed)?;
            (b"FontFile3", b"CIDFontType0")
        }
    };
    let to_unicode = file.alloc();
    file.stream(to_unicode, &mut dict([(b"Filter", flate())]), &unicode)?;
    let (bbox, ascent, descent) = match f.font.program.as_deref() {
        Some(FontProgram::Sfnt(s) | FontProgram::OpenTypeCff(s, _)) => {
            let k = 1000.0 / s.units_per_em().max(1) as f32;
            (s.bbox().map(|v| v as f32 * k), s.ascender() as f32 * k, s.descender() as f32 * k)
        }
        _ => ([-200.0, -250.0, 1200.0, 950.0], 750.0, -250.0),
    };
    let int = |v: f32| Object::Int(v.round() as i64);
    let lower = name.to_ascii_lowercase();
    let italic = lower.contains("italic") || lower.contains("oblique");
    let bold = lower.contains("bold");
    let descriptor = file.add(object(dict([
        (b"Type", Object::name(b"FontDescriptor")),
        (b"FontName", base()),
        (b"Flags", Object::Int(4 | (italic as i64) << 6)),
        (b"FontBBox", array(bbox.map(int))),
        (b"ItalicAngle", Object::Int(if italic { -12 } else { 0 })),
        (b"Ascent", int(ascent)),
        (b"Descent", int(descent)),
        (b"CapHeight", int(ascent * 0.8)),
        (b"StemV", Object::Int(if bold { 140 } else { 80 })),
        (key, reference(stream)),
    ])));
    let widths = array(f.codes.iter().map(|c| c.map_or(Object::Int(0), |c| Object::Real((glyph_width(&f.font, c.0) as f64 * 10.0).round() / 10.0))));
    let system = dict([(b"Registry", Object::string(b"Adobe")), (b"Ordering", Object::string(b"Identity")), (b"Supplement", Object::Int(0))]);
    let mut d = dict([
        (b"Type", Object::name(b"Font")),
        (b"Subtype", Object::name(kind)),
        (b"BaseFont", base()),
        (b"CIDSystemInfo", object(system)),
        (b"FontDescriptor", descriptor),
        (b"DW", Object::Int(0)),
        (b"W", array([Object::Int(0), widths])),
    ]);
    if key == b"FontFile2" {
        d.set(b"CIDToGIDMap", Object::name(b"Identity"));
    }
    let child = file.add(object(d));
    file.set(
        f.object,
        object(dict([
            (b"Type", Object::name(b"Font")),
            (b"Subtype", Object::name(b"Type0")),
            (b"BaseFont", base()),
            (b"Encoding", Object::name(b"Identity-H")),
            (b"DescendantFonts", array([child])),
            (b"ToUnicode", reference(to_unicode)),
        ])),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::document::Document;
    use crate::raster::pixmap::Pixmap;

    fn convert(data: &str, ext: &str) -> (AnyDocument, Document) {
        let doc = AnyDocument::from_bytes(data.as_bytes().to_vec(), ext).unwrap();
        let mut out = Vec::new();
        write_pdf(&doc, &(0..doc.page_count()).collect::<Vec<_>>(), &mut out).unwrap();
        (doc, Document::from_bytes(out).unwrap())
    }

    /// Mean difference of two pictures' samples.
    fn difference(a: &Pixmap, b: &Pixmap) -> f64 {
        assert_eq!((a.w, a.h), (b.w, b.h));
        let (x, y) = (a.to_rgb(), b.to_rgb());
        x.iter().zip(&y).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / x.len() as f64
    }

    #[test]
    fn looks_the_same_as_the_original() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="160">
            <defs><linearGradient id="g"><stop offset="0" stop-color="red"/><stop offset=".3" stop-color="white"/><stop offset="1" stop-color="blue"/></linearGradient>
            <radialGradient id="r"><stop offset="0" stop-color="#fff"/><stop offset="1" stop-color="#084"/></radialGradient>
            <mask id="m"><rect width="200" height="160" fill="url(#g)"/></mask></defs>
            <rect x="10" y="10" width="80" height="40" fill="url(#g)"/><circle cx="140" cy="35" r="28" fill="url(#r)"/>
            <g opacity=".5"><rect x="20" y="60" width="50" height="40" fill="green"/><rect x="40" y="70" width="50" height="40" fill="red"/></g>
            <path d="M100 70 q 30 40 60 0 t 30 20" fill="none" stroke="#a0f" stroke-width="5" stroke-dasharray="12 4" stroke-linecap="round"/>
            <g transform="skewX(20) scale(1 .5)"><rect x="10" y="240" width="40" height="40" fill="none" stroke="black" stroke-width="6"/></g>
            <rect x="100" y="110" width="80" height="40" fill="black" mask="url(#m)"/></svg>"##;
        let (doc, pdf) = convert(svg, "svg");
        let opts = crate::RenderOptions { zoom: 2.0, ..Default::default() };
        let d = difference(&doc.render(0, &opts).unwrap(), &crate::render::render_page(&pdf.page(0).unwrap(), &opts).unwrap());
        assert!(d < 0.25, "{d}");
    }

    #[test]
    fn keeps_text_links_and_headings() {
        let html = "<html><head><title>Sarlavha ўқув</title></head><body><h1>First</h1><p>Салом <b>дунё</b>, (a\\b) <a href='https://example.org/x'>there</a> and <a href='#end'>down</a></p>\
            <h2>Second</h2><p style='page-break-before: always' id='end'>Tugadi</p></body></html>";
        let (doc, pdf) = convert(html, "html");
        assert_eq!(pdf.page_count(), 2);
        let text = crate::text::extract_text(&pdf.page(0).unwrap());
        for w in ["First", "Салом дунё, (a\\b) there and down", "Second"] {
            assert!(text.contains(w), "{text}");
        }
        assert_eq!(pdf.info_string("Title").as_deref(), Some("Sarlavha ўқув"));
        let AnyDocument::Other(d) = &doc else { panic!() };
        let links = d.links(0);
        assert_eq!(links[0].target, Target::Uri("https://example.org/x".into()));
        assert!(matches!(links[1].target, Target::Page(1, _)), "{links:?}");
        let root = pdf.trailer().get(b"Root").map(|r| pdf.resolve(r)).unwrap();
        let outlines = pdf.dict_get(root.as_dict().unwrap(), b"Outlines");
        let first = pdf.dict_get(outlines.as_dict().unwrap(), b"First");
        assert_eq!(pdf.dict_get(first.as_dict().unwrap(), b"Title").as_string(), Some(&b"First"[..]));
        let below = pdf.dict_get(first.as_dict().unwrap(), b"First");
        assert_eq!(pdf.dict_get(below.as_dict().unwrap(), b"Title").as_string(), Some(&b"Second"[..]));
    }

    #[test]
    fn codes_need_no_escapes() {
        let font = Arc::new(PdfFont::from_program(None));
        let mut f = Font { object: 1, font, codes: vec![Some((0, 0))], map: HashMap::new() };
        for g in 1..3000 {
            let c = f.code(g, 0).to_be_bytes();
            assert!(c.iter().all(|b| !b"()\\\r".contains(b)), "{c:?}");
            assert_eq!(f.code(g, 0).to_be_bytes(), c);
        }
        assert_eq!(f.codes[f.map[&(2999, 0)] as usize], Some((2999, 0)));
    }
}
