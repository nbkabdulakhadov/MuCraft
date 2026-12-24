//! PostScript: programs that draw pages. They are run, and what they draw
//! becomes a PDF with its text, fonts, colours and pictures.

mod file;
mod graphics;
mod interp;
mod object;
mod pdf;
mod text;

pub use interp::MOST_STEPS;

use crate::error::{Error, Result};
use crate::pdf::document::Document;
use graphics::{State, M};
use interp::{Frame, Ps, Res, Stop};
use object::*;
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;

/// The paper that is being printed on.
#[derive(Default)]
pub struct Paper {
    w: f64,
    h: f64,
    /// What an EPS file says its picture takes.
    bounds: Option<[f64; 4]>,
    pub device: Option<Dict>,
    turned: bool,
    pages: Vec<(Vec<u8>, String, [f64; 4])>,
}

impl Paper {
    pub fn ctm(&self) -> M {
        M::default()
    }
    pub fn set(&mut self, w: f64, h: f64) {
        (self.w, self.h) = (w.clamp(1.0, 14_400.0), h.clamp(1.0, 14_400.0));
    }
    pub fn size(&self) -> (f64, f64) {
        (self.w, self.h)
    }
    pub fn area(&self) -> [f64; 4] {
        self.bounds.unwrap_or([0.0, 0.0, self.w, self.h])
    }
}

const MOST_PAGES: usize = 20_000;
/// Bytes of content of all pages at most.
const MOST_CONTENT: usize = 1 << 31;

/// Ends a page; the next one starts empty, or with what is on this.
pub fn show_page(s: &mut Ps, fresh: bool) -> Res {
    if s.canvas.len() > 1 {
        return Ok(());
    }
    (s.steps, s.bytes, s.drawn) = (0, 0, 0);
    let mut k = std::mem::take(&mut s.canvas[0]);
    let copy = k.out.clone();
    k.finish();
    let used = k.used.clone();
    s.page.pages.push((std::mem::take(&mut k.out), k.resources(), s.page.area()));
    if fresh {
        let (font, kept) = (s.gs.font.take(), std::mem::take(&mut s.gs.kept));
        s.gs = State { ctm: s.page.ctm(), font, kept, ..State::default() };
    } else {
        s.canvas[0].out = copy;
        s.canvas[0].used = used;
    }
    if s.page.pages.len() >= MOST_PAGES || s.page.pages.iter().map(|p| p.0.len()).sum::<usize>() > MOST_CONTENT {
        return Err(Stop::Quit);
    }
    Ok(())
}

/// A resource that is there from the start, or was defined.
pub fn resource(s: &mut Ps, kind: Name, k: &Obj) -> Res<Option<Obj>> {
    let key = s.key(k)?;
    let d = s.category(kind);
    if let Some(v) = d.v.borrow().get(key).cloned() {
        return Ok(Some(v));
    }
    let Key::Name(n) = key else { return Ok(None) };
    let (kind, name) = (s.names.text(kind), s.names.text(n));
    let empty = |s: &Ps| Some(Obj::lit(Val::Dict(s.dict())));
    Ok(match (&kind[..], &name[..]) {
        (b"ProcSet", b"CIDInit" | b"FontSetInit") => empty(s),
        (b"Encoding", n) => {
            let n = String::from_utf8_lossy(n).into_owned();
            let k = s.name(&n);
            Ps::get(&s.system, k).filter(|v| v.arr().is_some())
        }
        (b"ColorSpaceFamily" | b"Filter" | b"FontType" | b"FormType" | b"ImageType" | b"PatternType" | b"CIDFontType" | b"CMapType" | b"FMapType" | b"HalftoneType" | b"ShadingType" | b"FunctionType", _) => Some(k.clone()),
        (b"CMap", _) => {
            let t = String::from_utf8_lossy(&name).into_owned();
            if t != "Identity-H" && t != "Identity-V" && crate::font::cmap::load_system_cmap(&t).is_none() {
                return Ok(None);
            }
            let m = s.dict();
            s.put_name(&m, ".system", Obj::name(n));
            s.put_name(&m, "CMapName", Obj::name(n));
            s.put_name(&m, "WMode", Obj::int(t.ends_with("-V") as i64));
            Some(Obj::lit(Val::Dict(m)))
        }
        (b"CIDFont", _) => None,
        (b"Category", _) => empty(s),
        _ => None,
    })
}

/// The program, without what some systems put around it.
fn program(d: &[u8]) -> &[u8] {
    // A preview for Windows before or after it.
    if d.starts_with(&[0xC5, 0xD0, 0xD3, 0xC6]) && d.len() > 12 {
        let n = |i: usize| u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]) as usize;
        return d.get(n(4)..n(4).saturating_add(n(8)).min(d.len())).unwrap_or(&[]);
    }
    let mut d = d.strip_prefix(&[4]).unwrap_or(d);
    // Commands for printers before the program.
    if d.starts_with(b"\x1B%-12345X") {
        let head = &d[..d.len().min(8192)];
        if let Some(i) = head.windows(2).position(|w| w == b"%!") {
            d = &d[i..];
        }
    }
    d
}

pub fn is_ps(d: &[u8]) -> bool {
    let p = program(d);
    p.starts_with(b"%!") && !p[..p.len().min(64)].windows(5).any(|w| w == b"%PDF-")
}

/// What the comments at the beginning say.
#[derive(Default)]
struct Head {
    eps: bool,
    bounds: Option<[f64; 4]>,
    exact: Option<[f64; 4]>,
    media: Option<(f64, f64)>,
    turned: bool,
    title: String,
    author: String,
}

fn head(d: &[u8]) -> Head {
    let mut h = Head::default();
    let tail = &d[d.len().saturating_sub(8192)..];
    let start = &d[..d.len().min(1 << 16)];
    for (end, part) in [(false, start), (true, tail)] {
        for line in part.split(|c| matches!(c, b'\r' | b'\n')) {
            let t = String::from_utf8_lossy(&line[..line.len().min(400)]);
            if t.starts_with("%!PS-Adobe") {
                h.eps |= t.contains("EPSF") || t.contains("EPS");
                continue;
            }
            if !end && (t.starts_with("%%EndComments") || t.starts_with("%%BeginProlog") || t.starts_with("%%BeginSetup")) {
                break;
            }
            let Some((k, v)) = t.strip_prefix("%%").and_then(|t| t.split_once(':')) else { continue };
            let v = v.trim();
            let four = || -> Option<[f64; 4]> { v.split_whitespace().filter_map(|n| n.parse().ok()).collect::<Vec<f64>>().get(..4)?.try_into().ok().filter(|b: &[f64; 4]| b[2] > b[0] && b[3] > b[1]) };
            let text = || v.strip_prefix('(').and_then(|t| t.strip_suffix(')')).unwrap_or(v).to_string();
            match k {
                "BoundingBox" if h.bounds.is_none() || end => h.bounds = four().or(h.bounds),
                "HiResBoundingBox" | "ExactBoundingBox" if h.exact.is_none() || end => h.exact = four().or(h.exact),
                "DocumentMedia" | "DocumentPaperSizes" if h.media.is_none() => {
                    let n: Vec<f64> = v.split_whitespace().filter_map(|n| n.parse().ok()).collect();
                    h.media = match n[..] {
                        [w, h, ..] if w > 50.0 && h > 50.0 => Some((w, h)),
                        _ => size(v.split_whitespace().next().unwrap_or("")),
                    };
                }
                "Orientation" if !end => h.turned = v.starts_with("Landscape"),
                "Title" if h.title.is_empty() => h.title = text(),
                "For" | "Author" if h.author.is_empty() => h.author = text(),
                _ => {}
            }
        }
    }
    h
}

/// How pages are to be looked at, where their comments say it.
fn turns(d: &[u8]) -> Vec<Option<bool>> {
    let mut v = Vec::new();
    let mut at = 0;
    while let Some(i) = d[at..].windows(6).position(|w| w == b"%%Page") {
        at += i;
        // Comments stand at the beginning of a line.
        if at == 0 || matches!(d[at - 1], b'\r' | b'\n') {
            let l = &d[at..d[at..].iter().position(|c| matches!(c, b'\r' | b'\n')).map_or(d.len(), |n| at + n)];
            if l.starts_with(b"%%Page:") {
                v.push(None);
            } else if let (Some(t), Some(l)) = (v.last_mut(), l.strip_prefix(b"%%PageOrientation:")) {
                match l.trim_ascii() {
                    b"Landscape" => *t = Some(true),
                    b"Portrait" => *t = Some(false),
                    _ => {}
                }
            }
        }
        at += 6;
    }
    v
}

/// Papers by their names.
const PAPERS: [(&str, f64, f64); 18] = [
    ("letter", 612.0, 792.0), ("note", 612.0, 792.0), ("legal", 612.0, 1008.0), ("ledger", 1224.0, 792.0), ("11x17", 792.0, 1224.0), ("tabloid", 792.0, 1224.0), ("executive", 522.0, 756.0),
    ("a0", 2384.0, 3370.0), ("a1", 1684.0, 2384.0), ("a2", 1191.0, 1684.0), ("a3", 842.0, 1191.0), ("a4", 595.0, 842.0), ("a4small", 595.0, 842.0), ("a5", 420.0, 595.0), ("a6", 298.0, 420.0),
    ("b4", 709.0, 1001.0), ("b5", 499.0, 709.0), ("statement", 396.0, 612.0),
];

fn size(n: &str) -> Option<(f64, f64)> {
    let n = n.to_ascii_lowercase();
    PAPERS.iter().find(|p| p.0 == n).map(|p| (p.1, p.2))
}

/// Runs a program; the PDF that it makes.
pub fn to_pdf(data: &[u8]) -> Result<Vec<u8>> {
    // Programs call each other deeply; a stack of its own has the room.
    let data = program(data).to_vec();
    let flag = crate::util::stop::flag();
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || crate::util::stop::with(flag, || run(&data)))
        .map_err(|_| Error::Unsupported("no room to run the program".into()))?
        .join()
        .map_err(|_| Error::Syntax("the PostScript program failed".into()))?
}

fn run(data: &[u8]) -> Result<Vec<u8>> {
    let mut ops = interp::operators();
    ops.extend(graphics::operators());
    ops.extend(text::operators());
    for p in PAPERS {
        // Each name is an operator that chooses that paper.
        let f: interp::Action = |_| Ok(());
        ops.push((p.0, f));
    }
    let mut s = Ps::new(ops);
    let h = head(data);
    let (w, high) = h.media.unwrap_or(match h.bounds {
        // Paper that a picture fits on, as most have.
        Some(b) if !h.eps && (b[3] > 800.0 && b[2] <= 600.0) => (595.0, 842.0),
        _ => (612.0, 792.0),
    });
    s.page.set(w, high);
    s.page.turned = h.turned;
    if h.eps {
        s.page.bounds = h.exact.filter(|e| h.bounds.is_none_or(|b| (0..4).all(|i| (b[i] - e[i]).abs() < 2.0))).or(h.bounds);
    }
    // Words for papers set their size.
    for p in PAPERS {
        let v = s.nums(&[p.1, p.2]);
        let d = s.dict();
        s.put_name(&d, "PageSize", v);
        let set = s.name("setpagedevice");
        let a = View::new(vec![Obj::lit(Val::Dict(d)), Obj { v: Val::Name(set), x: true }], 0);
        s.define_system(p.0, Obj { v: Val::Arr(a), x: true });
    }
    s.gs.ctm = s.page.ctm();
    // Few programs draw much more than they have in them; one that paints a
    // path again and again while it grows does.
    s.most_drawn = 40 * data.len() + MOST_STEPS.load(Relaxed) as usize / 2;
    let f = Rc::new(file::File::new(Rc::from(data)));
    s.main = Some(f.clone());
    s.exec.push(Frame::File(f));
    let _ = s.run(0);
    // What was drawn without a word that the page is done.
    if s.canvas[0].painted || s.page.pages.is_empty() {
        s.canvas.truncate(1);
        let _ = show_page(&mut s, true);
    }
    let Ps { mut pdf, fonts, page, .. } = s;
    fonts.finish(&mut pdf);
    let tree = pdf.alloc();
    let mut kids = String::new();
    let n = page.pages.len();
    let turns = turns(data);
    for (i, (out, res, area)) in page.pages.into_iter().enumerate() {
        // Words on their side are read more easily upright.
        let turned = turns.get(i).copied().flatten().unwrap_or(page.turned) && area[3] - area[1] > area[2] - area[0];
        let c = pdf.stream("", &out, true);
        let id = pdf.add(format!("<</Type/Page/Parent {tree} 0 R/MediaBox[{}]/Resources {res}/Contents {c} 0 R{}>>", self::pdf::nums(&area), if turned { "/Rotate 90" } else { "" }));
        kids.push_str(&format!("{id} 0 R "));
    }
    pdf.set(tree, format!("<</Type/Pages/Count {n}/Kids[{kids}]>>"));
    let root = pdf.add(format!("<</Type/Catalog/Pages {tree} 0 R>>"));
    let hex = |t: &str| t.encode_utf16().fold("FEFF".to_string(), |s, u| s + &format!("{u:04X}"));
    let mut about = String::from("<</Producer(MuCraft)");
    for (k, v) in [("Title", &h.title), ("Author", &h.author)] {
        if !v.is_empty() {
            about.push_str(&format!("/{k}<{}>", hex(v)));
        }
    }
    let info = pdf.add(about + ">>");
    Ok(pdf.finish(root, info))
}

pub fn open(data: &[u8]) -> Result<Document> {
    Document::from_bytes(to_pdf(data)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::pixmap::Pixmap;
    use crate::{AnyDocument, RenderOptions};

    fn at(p: &Pixmap, x: i32, y: i32) -> [u8; 3] {
        p.row(y, x)[..3].try_into().unwrap()
    }

    fn doc(t: &str) -> AnyDocument {
        AnyDocument::from_bytes(t.as_bytes().to_vec(), "ps").unwrap()
    }

    #[test]
    fn eps_is_cut_to_its_picture() {
        let d = doc("%!PS-Adobe-3.0 EPSF-3.0\n%%BoundingBox: 100 200 140 230\n%%Title: (A picture)\n%%EndComments\n1 0 0 setrgbcolor 100 200 20 30 rectfill\ngsave 120 200 translate 20 30 scale 2 1 8 [2 0 0 -1 0 1] {<00 80>} image grestore showpage");
        let p = d.render(0, &RenderOptions::default()).unwrap();
        assert_eq!((d.page_count(), p.w, p.h), (1, 40, 30));
        assert_eq!((at(&p, 10, 15), at(&p, 25, 15), at(&p, 35, 15)), ([255, 0, 0], [0; 3], [128; 3]));
    }

    #[test]
    fn a_path_that_is_painted_while_it_grows() {
        // 20 000 lines, each painted with all before it: 3 GB if none is left out.
        let t = "%!PS\n0 0 moveto 1 1 20000 { 7 mod 100.123 lineto gsave stroke grestore } for showpage 10 10 50 50 rectfill showpage";
        let pdf = to_pdf(t.as_bytes()).unwrap();
        assert!(pdf.len() < 20 << 20, "{}", pdf.len());
        assert!(Document::from_bytes(pdf).unwrap().page_count() > 0);
    }

    #[test]
    fn programs_compute() {
        let d = doc("%!PS\n/Courier findfont 12 scalefont setfont /line { 72 exch moveto show } def /s 20 string def
            /fact { dup 1 le { pop 1 } { dup 1 sub fact mul } ifelse } def (fact ) 700 line 10 fact s cvs show
            (caught ) 680 line { 1 0 div } stopped { pop pop $error /errorname get s cvs show } if
            (sum ) 660 line 0 [1 2.5 3] { add } forall s cvs show
            (dict ) 640 line << /a 1 /b 2 >> 0 exch { exch pop add } forall s cvs show
            (kept ) 620 line /x 1 def save /x 2 def restore x s cvs show
            (data ) 600 line currentfile /ASCIIHexDecode filter 5 string readstring\n48656C6C6F> pop show
            (roll ) 580 line 1 2 3 3 1 roll s cvs show s cvs show s cvs show
            (exit ) 560 line 0 { 1 add dup 7 eq { exit } if } loop s cvs show showpage");
        let t = d.text(0);
        for l in ["fact 3628800", "caught undefinedresult", "sum 6.5", "dict 3", "kept 1", "data Hello", "roll 213", "exit 7"] {
            assert!(t.contains(l), "{l} in {t}");
        }
    }

    #[test]
    fn drawn_fonts_and_clips() {
        // A glyph that fills its square; then the colour from before the clip.
        let d = doc("%!PS\n/F 6 dict dup begin /FontType 3 def /FontMatrix [1 0 0 1 0 0] def /FontBBox [0 0 1 1] def /Encoding 256 array def 0 1 255 { Encoding exch /q put } for
            /BuildChar { pop pop 1 0 0 0 1 1 setcachedevice 0 0 1 1 rectfill } def end definefont pop
            0 0 1 setrgbcolor 0 0 10 10 rectfill gsave 100 100 50 50 rectclip 0 1 0 setrgbcolor 0 0 600 700 rectfill grestore
            200 100 moveto /F 40 selectfont (a) show showpage");
        let p = d.render(0, &RenderOptions::default()).unwrap();
        assert_eq!((at(&p, 125, 792 - 125), at(&p, 160, 792 - 125), at(&p, 220, 792 - 120)), ([0, 255, 0], [255; 3], [0, 0, 255]));
    }

    #[test]
    fn programs_without_end_are_ended() {
        for t in ["%!PS\n{ [ 1 2 3 ] pop } loop", "%!PS\n/f { f f } def f", "%!PS\n[] { [ exch ] } 300000 { dup exec } repeat", "%!PS\n0 0 moveto { 1 1 1000 { dup lineto } for gsave } loop", "%!PS\n{ save } loop", "%!PS\n{ 0 0 9 9 rectclip } loop", "%!PS\n0 0 moveto { 9 9 lineto clip } loop"] {
            assert_eq!(doc(t).page_count(), 1);
        }
    }
}
