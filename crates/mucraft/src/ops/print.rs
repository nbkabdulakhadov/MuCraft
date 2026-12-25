//! Size, colours and transparency.

use super::{need, opt, File, Kind, Op, Res, Run, Task, DROP};
use super::Effect::{Reads, Rewrites};
use crate::pdf::colors::{convert, Target};
use crate::pdf::edit::Edit;
use crate::pdf::lossy::{self, Loss, Usage};
use crate::pdf::opaque;
use crate::pdf::protect::Seal;
use crate::pdf::shrink::{smallest, Effort, Passes};
use crate::output::raster::{encode, Colors, Format};
use crate::formats::AnyDocument;
use crate::render::{render_page, RenderOptions};
use crate::text::page::{read, Form};

pub const OPS: &[Op] = &[
    Op {
        name: "optimize",
        help: "makes a file smaller",
        effect: Rewrites,
        opts: &[
            opt("level", Kind::Text, "low, recommended or extreme: images lose detail; without it nothing is lost"),
            opt("dpi", Kind::Number, "images have at most so many pixels to an inch"),
            opt("quality", Kind::Integer, "of images that become JPEG, 1 to 100"),
            opt("grayscale", Kind::Flag, "without colours"),
            opt("objectStreams", Kind::Flag, "pack objects into streams (true)"),
            opt("dedup", Kind::Flag, "equal objects once (true)"),
            opt("recompressImages", Kind::Flag, "compress images again without loss (true)"),
            opt("compressStreams", Kind::Flag, "compress all other streams (true)"),
            opt("subsetFonts", Kind::Flag, "fonts without the glyphs that nothing shows (true)"),
            DROP,
        ],
        run: Run::Each(optimize),
    },
    Op {
        name: "convert-colors",
        help: "all colours in one colour space",
        effect: Rewrites,
        opts: &[need("target", Kind::Text, "cmyk, rgb, gray or output-intent"), DROP],
        run: Run::Each(colors),
    },
    Op {
        name: "flatten-transparency",
        help: "replaces what is transparent by images",
        effect: Rewrites,
        opts: &[opt("dpi", Kind::Number, "pixels to an inch of the images (300)"), DROP],
        run: Run::Each(flatten),
    },
    Op {
        name: "render",
        help: "draws pages as images",
        effect: Reads,
        opts: &[opt("pages", Kind::Pages, "the pages to draw (all)"), opt("dpi", Kind::Number, "pixels to an inch (150)"), opt("format", Kind::Text, "png (as without it), jpeg, webp, ppm, pgm, pbm, pam, svg; or of the text and its places: html, xhtml, stext or stext.json"), opt("quality", Kind::Integer, "of JPEG, 1 to 100 (100), or WebP (80)")],
        run: Run::Each(render),
    },
];

fn quality(t: &Task) -> Res<Option<u8>> {
    match t.number("quality") {
        None => Ok(None),
        Some(q) if (1.0..=100.0).contains(&q) => Ok(Some(q as u8)),
        _ => Err("\"quality\" must be from 1 to 100".into()),
    }
}

fn optimize(t: &Task) -> Res<Vec<File>> {
    let mut loss = match t.text("level").unwrap_or("") {
        "" => None,
        "low" => Some(Loss { dpi: 220.0, quality: 85 }),
        "recommended" => Some(Loss { dpi: 150.0, quality: 72 }),
        "extreme" => Some(Loss { dpi: 96.0, quality: 45 }),
        l => return Err(format!("\"level\" must be low, recommended or extreme, got \"{l}\"")),
    };
    if let Some(dpi) = t.number("dpi") {
        if !(10.0..=5000.0).contains(&dpi) {
            return Err("\"dpi\" must be from 10 to 5000".into());
        }
        loss.get_or_insert(Loss { dpi, quality: 85 }).dpi = dpi;
    }
    if let Some(q) = quality(t)? {
        loss.get_or_insert(Loss { dpi: f32::INFINITY, quality: q }).quality = q;
    }
    let on = |n: &str| !t.has(n) || t.flag(n);
    // Without colours first: the images are then made of what is left.
    let gray = if t.flag("grayscale") {
        let mut e = Edit::new(&t.doc);
        convert(&mut e, Target::Gray);
        Some(super::open(&File::new("", super::rewrite(e)?), "")?)
    } else {
        None
    };
    let doc = gray.as_ref().unwrap_or(&t.doc);
    let mut e = Edit::new(doc);
    let fonts = on("subsetFonts");
    if loss.is_some() || fonts {
        let used = Usage::of(doc);
        if let Some(l) = &loss {
            lossy::images(&mut e, &used, l);
        }
        if fonts {
            lossy::fonts(&mut e, &used);
        }
    }
    let passes = Passes { effort: Effort::Best, pack: on("objectStreams"), merge: on("dedup"), images: on("recompressImages"), streams: on("compressStreams") };
    let changes = e.changes.into_iter().map(|(r, o)| (r.num, o)).collect();
    let mut out = smallest(doc, &changes, passes).into_vec();
    // Another program may have done better.
    if gray.is_none() && !t.doc.is_encrypted() && !t.doc.was_repaired() && out.len() >= t.file.data.len() {
        out = t.file.data.to_vec();
    }
    if let Some(s) = Seal::of(&t.doc) {
        out = s.close(out).map_err(|e| e.to_string())?;
    }
    Ok(t.same(out))
}

fn colors(t: &Task) -> Res<Vec<File>> {
    let to = match t.text("target").unwrap_or("") {
        "cmyk" => Target::Cmyk,
        "rgb" => Target::Rgb,
        "gray" | "grey" => Target::Gray,
        "output-intent" => Target::of_intent(&t.doc).ok_or("the document has no output intent")?,
        s => return Err(format!("\"target\" must be cmyk, rgb, gray or output-intent, got \"{s}\"")),
    };
    let mut e = Edit::new(&t.doc);
    convert(&mut e, to);
    t.rewritten(e)
}

fn flatten(t: &Task) -> Res<Vec<File>> {
    let dpi = t.number("dpi").unwrap_or(300.0);
    if !(20.0..=2400.0).contains(&dpi) {
        return Err("\"dpi\" must be from 20 to 2400".into());
    }
    let mut e = Edit::new(&t.doc);
    opaque::flatten(&mut e, dpi);
    t.rewritten(e)
}

fn render(t: &Task) -> Res<Vec<File>> {
    let dpi = t.number("dpi").unwrap_or(150.0);
    if !(1.0..=4800.0).contains(&dpi) {
        return Err("\"dpi\" must be at least 1".into());
    }
    let asked = t.text("format").unwrap_or("png");
    let q = quality(t)?;
    if q.is_some() && !matches!(asked, "jpeg" | "jpg" | "webp") {
        return Err("\"quality\" is of jpeg and webp only".into());
    }
    let form = match asked {
        "html" => Some(Form::Html),
        "xhtml" => Some(Form::Xhtml),
        "stext" | "xml" => Some(Form::Xml),
        "stext.json" | "json" => Some(Form::Json),
        _ => None,
    };
    if let Some(f) = form {
        return text_pages(t, f, asked);
    }
    if asked == "svg" {
        let doc = AnyDocument::Pdf(t.doc.clone());
        return t.pages("pages")?.into_iter().map(|p| Ok(File::new(format!("{}_{}.svg", t.file.stem(), p + 1), crate::output::svg::page(&doc, p).map_err(|e| e.to_string())?.into_bytes()))).collect();
    }
    let (format, end) = match asked {
        "png" => (Format::Png, "png"),
        "jpeg" | "jpg" => (Format::Jpeg(crate::codec::jpeg::encode::EncodeOptions { quality: q.unwrap_or(100), dpi: dpi as u16, ..Default::default() }), "jpg"),
        "webp" => (Format::Webp(crate::codec::webp::EncodeOptions { quality: q.unwrap_or(80), ..Default::default() }), "webp"),
        "ppm" => (Format::Ppm, "ppm"),
        "pgm" => (Format::Pgm, "pgm"),
        "pbm" => (Format::Pbm, "pbm"),
        "pam" => (Format::Pam, "pam"),
        f => return Err(format!("\"format\" must be png, jpeg, webp, ppm, pgm, pbm, pam, svg, html, xhtml, stext or stext.json, got \"{f}\"")),
    };
    let pages = t.pages("pages")?;
    let mut out = Vec::new();
    for part in pages.chunks(crate::codec::threads().max(1)) {
        for f in crate::codec::par_map(part, |p| -> Res<File> {
            let page = t.doc.page(*p).map_err(|e| e.to_string())?;
            let (w, h) = page.size();
            if w as f64 * h as f64 * (dpi as f64 / 72.0).powi(2) > 5e8 {
                return Err(format!("page {} is too large for this resolution", p + 1));
            }
            let pix = render_page(&page, &RenderOptions { zoom: dpi / 72.0, ..Default::default() }).map_err(|e| e.to_string())?;
            let data = encode(&pix, format, Colors::Rgb, 6).map_err(|e| e.to_string())?;
            Ok(File::new(format!("{}_{}.{end}", t.file.stem(), p + 1), data))
        }) {
            out.push(f?);
        }
    }
    Ok(out)
}

/// The text of the pages with its places, in one file.
fn text_pages(t: &Task, form: Form, end: &str) -> Res<Vec<File>> {
    let doc = AnyDocument::Pdf(t.doc.clone());
    let pages = t.pages("pages")?;
    let name = format!("{}.{end}", t.file.stem());
    let mut out = form.head(&name);
    for (k, &p) in pages.iter().enumerate() {
        let page = read(&doc, p, form.images()).map_err(|e| format!("page {}: {e}", p + 1))?;
        out.push_str(&form.page(&page, p + 1, k == 0));
    }
    out.push_str(form.tail());
    Ok(vec![File::new(name, out.into_bytes())])
}

#[cfg(test)]
mod tests {
    use super::super::tests::{one, sample};
    use super::super::{run, Json, Stage};
    use super::*;
    use crate::pdf::document::Document;

    fn open(f: &File) -> Document {
        Document::from_shared(f.data.clone()).unwrap()
    }

    /// A page with content of our own, its resources and other objects.
    fn page(content: &str, resources: &str, more: &[(usize, String)]) -> Vec<u8> {
        let mut s = String::from("%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
        s += &format!("3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << {resources} >> >>\nendobj\n");
        s += &format!("4 0 obj\n<< /Length {} >>\nstream\n{content}\nendstream\nendobj\n", content.len());
        more.iter().for_each(|(n, o)| s += &format!("{n} 0 obj\n{o}\nendobj\n"));
        s += "trailer << /Root 1 0 R /Size 40 >>\n";
        s.into_bytes()
    }

    fn at(d: &Document, x: usize, y: usize) -> [u8; 3] {
        let p = render_page(&d.page(0).unwrap(), &RenderOptions::default()).unwrap();
        let i = (y * p.w as usize + x) * 3;
        [p.data[i], p.data[i + 1], p.data[i + 2]]
    }

    fn near(a: [u8; 3], b: [u8; 3], by: u8) -> bool {
        a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= by)
    }

    fn colorful() -> Vec<u8> {
        let hex = |d: &[u8]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let image = |cs: &str, bits: u32, d: &[u8]| format!("<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent {bits} /ColorSpace {cs} /Filter /ASCIIHexDecode /Length {} >>\nstream\n{}>\nendstream", d.len() * 2 + 1, hex(d));
        let content = "1 0 0 rg 0 80 20 20 re f /S cs 1 scn 20 80 20 20 re f 0 0 1 0 k 40 80 20 20 re f /P cs 0 1 0 /T scn 60 80 20 20 re f \
            q 20 0 0 20 0 60 cm /I Do Q q 20 0 0 20 20 60 cm /J Do Q q 20 0 0 20 40 60 cm BI /W 1 /H 1 /BPC 8 /CS /RGB /F /AHx ID 0000ff> EI Q /Pattern cs /G scn 0 40 40 20 re f 0.5 g 80 80 20 20 re f";
        let res = "/ColorSpace << /S [/Separation /Spot /DeviceRGB << /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [0 0.5 0] /N 1 >>] /P [/Pattern /DeviceRGB] >> /XObject << /I 10 0 R /J 11 0 R >> /Pattern << /T 12 0 R /G 13 0 R >>";
        let tile = "0 0 5 5 re f";
        let more = [
            (10, image("/DeviceRGB", 8, &[255, 0, 0, 0, 0, 255])),
            (11, image("[/Indexed /DeviceRGB 1 <00ff00ff00ff>]", 1, &[0x40])),
            (12, format!("<< /PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 5 5] /XStep 5 /YStep 5 /Resources << >> /Length {} >>\nstream\n{tile}\nendstream", tile.len())),
            (13, "<< /PatternType 2 /Shading << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 40 0] /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >> >>".into()),
        ];
        page(content, res, &more)
    }

    #[test]
    fn one_color_space() {
        let data = colorful();
        let old = Document::from_bytes(data.clone()).unwrap();
        let spots = [(10, 10), (30, 10), (50, 10), (70, 10), (5, 30), (15, 30), (25, 30), (35, 30), (50, 30), (5, 50), (35, 50), (90, 10)];
        for (target, names) in [("rgb", &["DeviceGray", "DeviceCMYK", "Separation"][..]), ("gray", &["DeviceRGB", "DeviceCMYK", "Separation"]), ("cmyk", &["DeviceRGB", "DeviceGray", "Separation"])] {
            let f = one(Stage::new("convert-colors").with("target", target), &data);
            let d = open(&f);
            for n in names {
                assert!(!f.data.windows(n.len()).any(|w| w == n.as_bytes()), "{target} has {n}");
            }
            for (x, y) in spots {
                let (a, b) = (at(&old, x, y), at(&d, x, y));
                match target {
                    "gray" => {
                        let l = (0.299 * a[0] as f32 + 0.587 * a[1] as f32 + 0.114 * a[2] as f32) as u8;
                        assert!(near(b, [l; 3], 3), "{x} {y}: {a:?} {b:?}");
                    }
                    "rgb" => assert!(near(a, b, 2), "{x} {y}: {a:?} {b:?}"),
                    // Inks cannot do all that light does, but the weakest
                    // part stays the weakest.
                    _ => assert!((0..3).min_by_key(|i| a[*i]).is_some_and(|i| b[i] as u16 <= b.iter().copied().min().unwrap_or(0) as u16 + 40), "{x} {y}: {a:?} {b:?}"),
                }
            }
        }
        assert!(run(&[Stage::new("convert-colors").with("target", "output-intent")], &[File::new("a.pdf", data)]).unwrap_err().contains("output intent"));
    }

    #[test]
    fn nothing_shows_through() {
        let content = "0 0 1 rg 0 0 100 100 re f q /A gs 1 0 0 rg 20 20 40 40 re f Q BT /F 10 Tf 5 85 Td (text) Tj ET q 20 0 0 20 70 70 cm /I Do Q";
        let res = "/ExtGState << /A << /ca 0.5 /BM /Multiply >> >> /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> /XObject << /I 10 0 R >>";
        let image = |cs: &str, d: &str, more: &str| format!("<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /{cs} /Filter /ASCIIHexDecode {more} /Length {} >>\nstream\n{d}>\nendstream", d.len() + 1);
        let data = page(content, res, &[(10, image("DeviceRGB", "00ff00", "/SMask 11 0 R")), (11, image("DeviceGray", "80", ""))]);
        let f = one(Stage::new("flatten-transparency").with("dpi", 144), &data);
        let (old, new) = (Document::from_bytes(data).unwrap(), open(&f));
        for (x, y) in [(5, 5), (40, 60), (21, 41), (59, 79), (61, 81), (80, 20), (95, 50)] {
            assert!(near(at(&old, x, y), at(&new, x, y), 3), "{x} {y}: {:?} {:?}", at(&old, x, y), at(&new, x, y));
        }
        for n in ["/ca ", "Multiply", "SMask"] {
            assert!(!f.data.windows(n.len()).any(|w| w == n.as_bytes()), "{n}");
        }
        assert!(!opaque::is_transparent(&new.page(0).unwrap()) && opaque::is_transparent(&old.page(0).unwrap()));
        assert!(crate::text::extract_text(&new.page(0).unwrap()).contains("text"));
    }

    #[test]
    fn smaller_files() {
        // A picture with soft shades and some noise, three times as fine as
        // is seen.
        let (w, h) = (300, 300);
        let mut seed = 1u32;
        let px: Vec<u8> = (0..w * h * 3)
            .map(|i| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (((i / 3 % w) as f32 / 40.0).sin() * 60.0 + ((i / 3 / w) as f32 / 30.0 + (i % 3) as f32).cos() * 50.0 + 128.0) as u8 + (seed >> 29) as u8
            })
            .collect();
        let image = File::new("i.png", crate::codec::png::encode_png(w as u32, h as u32, 3, &px, 6));
        let base = run(&[Stage::new("stamp-image").with("image", "i.png").with("width", 80).with("x", 10).with("y", 10)], &[File::new("a.pdf", sample(1, "")), image]).unwrap().remove(0);
        let size = |s: Stage| {
            let f = one(s, &base.data);
            let d = open(&f);
            assert!(near(at(&d, 50, 150), at(&open(&base), 50, 150), 14));
            assert!(crate::text::extract_text(&d.page(0).unwrap()).contains("page 0"));
            f.data.len()
        };
        let s = || Stage::new("optimize");
        let (none, low, mid, high) = (size(s()), size(s().with("level", "low")), size(s().with("level", "recommended")), size(s().with("level", "extreme")));
        assert!(none <= base.data.len() && low < none / 4 && mid < low && high < mid, "{} {none} {low} {mid} {high}", base.data.len());
        let gray = one(s().with("level", "extreme").with("grayscale", true), &base.data);
        assert!(gray.data.len() < high && at(&open(&gray), 50, 150).windows(2).all(|c| c[0] == c[1]));
        // Not packed, all can be read as text.
        let plain = one(s().with("objectStreams", false), &base.data);
        assert!(!plain.data.windows(6).any(|w| w == b"ObjStm") && open(&plain).page_count() == 1);
        // What is encrypted stays so.
        let out = run(&[Stage::new("encrypt").with("userPassword", "u"), s().with("level", "low")], &[base.clone()]).unwrap();
        let d = open(&out[0]);
        assert!(d.needs_password() && d.authenticate("u") && out[0].data.len() < none);
    }

    #[test]
    fn pages_as_images() {
        let data = sample(3, "");
        let out = run(&[Stage::new("render").with("dpi", 72).with("pages", "3,1")], &[File::new("x/a.pdf", data.clone())]).unwrap();
        assert_eq!(out.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["a_3.png", "a_1.png"]);
        let p = crate::codec::png::decode_png(&out[0].data).unwrap();
        assert_eq!((p.width, p.height), (102, 200));
        let out = run(&[Stage::new("select").with("pages", "1"), Stage::new("render").with("format", "jpeg").with("quality", 50)], &[File::new("a.pdf", data.clone())]).unwrap();
        assert!(out.len() == 2 && out[0].name == "a.pdf" && out[1].name == "a_1.jpg" && out[1].data.starts_with(&[0xFF, 0xD8]));
        assert!(run(&[Stage::new("render").with("quality", 50)], &[File::new("a.pdf", data)]).is_err());
        let _ = Json::Null;
    }
}
