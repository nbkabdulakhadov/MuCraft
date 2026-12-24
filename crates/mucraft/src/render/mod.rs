//! Page rendering: content interpretation onto devices.

pub mod cache;
pub mod colorspace;
pub mod device;
pub mod draw;
pub mod font;
pub mod fontsub;
pub mod function;
pub mod icc;
pub mod image;
pub mod interp;
pub mod sample;
pub mod shading;

use crate::error::Result;
use crate::geom::{IRect, Matrix, Rect};
use crate::pdf::object::{Dict, ObjRef, Object, Stream};
use crate::pdf::page::Page;
use crate::raster::pixmap::Pixmap;
use device::Device;
use interp::{Interp, OcConfig};
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    /// Scale factor (dpi / 72).
    pub zoom: f32,
    /// Extra rotation in degrees (multiple of 90).
    pub rotate: i32,
    /// Transparent background (RGBA) instead of white RGB.
    pub alpha: bool,
    /// Render annotation appearances.
    pub annotations: bool,
    /// Simulate overprinting (overprint preview). None: when the page
    /// turns overprint on.
    pub overprint: Option<bool>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions { zoom: 1.0, rotate: 0, alpha: false, annotations: true, overprint: None }
    }
}

/// Page-space to device-space transform and the device pixel bounds.
pub fn page_transform(page: &Page, zoom: f32, rotate: i32) -> (Matrix, IRect) {
    let base = page.base_transform();
    let mut m = base.concat(&Matrix::scale(zoom, zoom));
    if rotate % 360 != 0 {
        m = m.concat(&Matrix::rotate(rotate as f32));
    }
    let b = m.transform_rect(&page.crop_box());
    let m = m.concat(&Matrix::translate(-b.x0, -b.y0));
    let b = m.transform_rect(&page.crop_box());
    let ir = IRect::new(0, 0, (b.width() - 0.01).ceil().max(1.0) as i32, (b.height() - 0.01).ceil().max(1.0) as i32);
    (m, ir)
}

fn oc_config(page: &Page) -> Arc<OcConfig> {
    Arc::new(OcConfig::load(&page.doc))
}

/// Runs the page contents (and optionally annotations) on a device.
pub fn run_page(page: &Page, dev: &mut dyn Device, ctm: Matrix, annotations: bool) {
    let doc = &page.doc;
    let oc = oc_config(page);
    let res = page.resources();
    let content = page.contents();
    {
        let mut it = Interp::new(doc, dev, ctm, oc.clone());
        // Clip to the crop box.
        it.run(&content, res.as_ref());
    }
    if annotations {
        run_annotations(page, dev, ctm, oc);
    }
}

fn run_annotations(page: &Page, dev: &mut dyn Device, ctm: Matrix, oc: Arc<OcConfig>) {
    for a in page.annotations() {
        annotation(page, dev, ctm, &oc, a);
    }
}

/// Runs one annotation of a page as it shows.
pub fn run_annotation(page: &Page, dev: &mut dyn Device, ctm: Matrix, a: &Dict) {
    annotation(page, dev, ctm, &oc_config(page), Arc::new(a.clone()))
}

fn annotation(page: &Page, dev: &mut dyn Device, ctm: Matrix, oc: &Arc<OcConfig>, mut a: Arc<Dict>) {
    let doc = &page.doc;
    let flags = doc.dict_get_int(&a, b"F").unwrap_or(0);
    if flags & (2 | 32) != 0 || doc.dict_get(&a, b"Subtype").is_name(b"Popup") {
        return;
    }
    if a.get(b"OC").is_some_and(|o| !oc.visible(doc, o)) {
        return;
    }
    let ap = doc.dict_get(&a, b"AP");
    let n = match ap.as_dict() {
        Some(apd) => apd.get(b"N").cloned().unwrap_or(Object::Null),
        None => {
            let Some((d, ap)) = crate::pdf::acrobat::appearance(doc, &a) else { return };
            a = Arc::new(d);
            ap
        }
    };
    let mut nref = n.as_ref();
    let mut nobj = doc.resolve(&n);
    if nobj.as_stream().is_none() {
        // Appearance states.
        let Some(states) = nobj.as_dict() else { return };
        let Some(st) = doc.dict_get(&a, b"AS").as_name().map(|s| s.to_vec()) else { return };
        let Some(o) = states.get(&st).cloned() else { return };
        nref = o.as_ref();
        nobj = doc.resolve(&o);
    }
    let Some(s) = nobj.as_stream().cloned() else { return };
    run_appearance(page, dev, ctm, oc, &a, &s, nref);
}

/// Draws one of the appearances of an annotation.
fn run_appearance(page: &Page, dev: &mut dyn Device, ctm: Matrix, oc: &Arc<OcConfig>, a: &Dict, s: &Arc<Stream>, id: Option<ObjRef>) {
    let doc = &page.doc;
    let Some(rect) = a.get(b"Rect").and_then(|r| doc.rect(r)) else { return };
    let bbox = s.dict.get(b"BBox").and_then(|b| doc.rect(b)).unwrap_or(rect);
    let fm = doc.dict_get(&s.dict, b"Matrix").to_f32_array::<6>().map(Matrix::from_array).unwrap_or_default();
    let t = fm.transform_rect(&bbox);
    if t.width() <= 0.0 || t.height() <= 0.0 {
        return;
    }
    let sx = rect.width() / t.width();
    let sy = rect.height() / t.height();
    let am = Matrix::new(sx, 0.0, 0.0, sy, rect.x0 - t.x0 * sx, rect.y0 - t.y0 * sy);
    let mut it = Interp::new(doc, dev, am.concat(&ctm), oc.clone());
    it.run_form(s, id, page.resources().as_ref());
}

/// Runs all that a page has, also what does not show: every layer, and
/// every appearance of its annotations.
pub fn run_everything(page: &Page, dev: &mut dyn Device, ctm: Matrix) {
    let doc = &page.doc;
    let oc = Arc::new(OcConfig::default());
    Interp::new(doc, dev, ctm, oc.clone()).run(&page.contents(), page.resources().as_ref());
    for a in page.annotations() {
        let ap = doc.dict_get(&a, b"AP");
        for (_, o) in ap.as_dict().into_iter().flat_map(|d| d.iter()) {
            match doc.resolve(o) {
                Object::Stream(s) => run_appearance(page, dev, ctm, &oc, &a, &s, o.as_ref()),
                Object::Dict(states) => {
                    for (_, o) in states.iter() {
                        if let Object::Stream(s) = doc.resolve(o) {
                            run_appearance(page, dev, ctm, &oc, &a, &s, o.as_ref());
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// Renders a page to a pixmap.
pub fn render_page(page: &Page, opts: &RenderOptions) -> Result<Pixmap> {
    render_page_in(page, opts, Vec::new())
}

/// [`render_page`] into the memory of an earlier pixmap (its `data`), for
/// rendering many pages in a row.
pub fn render_page_in(page: &Page, opts: &RenderOptions, buf: Vec<u8>) -> Result<Pixmap> {
    let (ctm, ir) = page_transform(page, opts.zoom, opts.rotate);
    let pix = if opts.alpha { Pixmap::filled_in(buf, ir, 4, true, 0) } else { Pixmap::filled_in(buf, ir, 3, false, 255) };
    let caches = &page.doc.inner.resources;
    let mut dev = draw::DrawDevice::new(pix, Some(caches));
    let doc = &page.doc;
    let overprint = opts.overprint.unwrap_or_else(|| interp::page_uses_overprint(page));
    if overprint {
        dev.set_overprint(colorspace::doc_cmyk_conv(doc));
    }
    run_page(page, &mut dev, ctm, opts.annotations);
    Ok(dev.finish())
}

/// Bounds helper for callers.
pub fn page_device_bounds(page: &Page, zoom: f32) -> Rect {
    page_transform(page, zoom, 0).1.to_rect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::document::Document;

    fn pdf(page_res: &str, content: &str, extra: &[String]) -> Document {
        let mut objs: Vec<String> = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>".into(),
            format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources {page_res} >>"),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ];
        objs.extend(extra.iter().cloned());
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let x = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
        Document::from_bytes(out).unwrap()
    }

    fn px(doc: &Document, opts: RenderOptions, x: i32, y: i32) -> [u8; 3] {
        let pix = render_page(&doc.page(0).unwrap(), &opts).unwrap();
        let r = pix.row(y, x);
        [r[0], r[1], r[2]]
    }

    fn form(group: &str, body: &str) -> String {
        format!("<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Group << /S /Transparency {group} >> /Resources << /ExtGState << /M << /BM /Multiply >> /H << /ca 0.5 >> >> >> /Length {} >>\nstream\n{body}\nendstream", body.len())
    }

    /// Glyphs, patterns and masks that draw themselves, and forms that each
    /// draw the next a hundred times, come to an end.
    #[test]
    fn what_draws_itself_ends() {
        let o = RenderOptions::default();
        let stream = |d: &str, body: &str| format!("<< {d} /Length {} >>\nstream\n{body}\nendstream", body.len());
        let glyph = "1000 0 d0 1 0 0 rg 0 0 500 500 re f BT /T 500 Tf (AAAA) Tj ET";
        let font = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [1000] /Encoding << /Differences [65 /A] >> /CharProcs << /A 6 0 R >> /Resources << /Font << /T 5 0 R >> >> >>";
        let d = pdf("<< /Font << /T 5 0 R >> >>", "BT /T 80 Tf 10 10 Td (A) Tj ET", &[font.into(), stream("", glyph)]);
        assert_eq!((px(&d, o, 20, 80), px(&d, o, 80, 20)), ([255, 0, 0], [255; 3]));
        let cell = stream("/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources << /Pattern << /P 5 0 R >> >>", "0 0 1 rg 0 0 10 10 re f /Pattern cs /P scn 0 0 10 10 re f");
        let d = pdf("<< /Pattern << /P 5 0 R >> >>", "/Pattern cs /P scn 0 0 100 100 re f", &[cell]);
        assert_eq!(px(&d, o, 50, 50), [0, 0, 255]);
        let forms: Vec<String> = (5..15).map(|i| stream(&format!("/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /XObject << /F {} 0 R >> >>", i + 1), &"/F Do ".repeat(100))).collect();
        pdf("<< /XObject << /F 5 0 R >> >>", "/F Do", &forms).page(0).map(|p| render_page(&p, &o).unwrap()).unwrap();
        // A mask that is made of itself hides what is painted under it.
        let masked = stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /ExtGState << /M << /SMask << /S /Luminosity /G 5 0 R >> >> >> >>",
            &format!("1 0 0 rg 0 0 50 100 re f {} 0 0 100 20 re f", "/M gs 0 0 1 rg 0 0 100 50 re f ".repeat(100)),
        );
        let d = pdf("<< /XObject << /F 5 0 R >> >>", "/F Do 0 1 0 rg 90 90 10 10 re f", &[masked]);
        assert_eq!([(20, 80), (80, 80), (20, 20), (95, 5)].map(|(x, y)| px(&d, o, x, y)), [[255, 0, 0], [255; 3], [255, 0, 0], [0, 255, 0]]);
    }

    #[test]
    fn non_isolated_and_knockout_groups() {
        let o = RenderOptions::default();
        // Multiply against the backdrop (non-isolated) or nothing (isolated).
        let res = "<< /XObject << /G 5 0 R >> >>";
        let blue = "/M gs 0 0 1 rg 10 10 80 80 re f";
        let d = pdf(res, "1 1 0 rg 0 0 100 100 re f /G Do", &[form("", blue)]);
        assert_eq!(px(&d, o, 50, 50), [0, 0, 0]);
        let d = pdf(res, "1 1 0 rg 0 0 100 100 re f /G Do", &[form("/I true", blue)]);
        assert_eq!(px(&d, o, 50, 50), [0, 0, 255]);
        // Overlapping half-transparent squares: compounded, or knocked out.
        let sq = "/H gs 0 0 1 rg 10 10 50 50 re f 40 40 50 50 re f";
        let plain = px(&pdf(res, "/G Do", &[form("/I true", sq)]), o, 50, 50);
        let ko = px(&pdf(res, "/G Do", &[form("/I true /K true", sq)]), o, 50, 50);
        let single = px(&pdf(res, "/G Do", &[form("/I true /K true", sq)]), o, 20, 80);
        assert!(plain[0] < ko[0], "{plain:?} {ko:?}");
        assert!((ko[0] as i32 - single[0] as i32).abs() <= 2, "{ko:?} {single:?}");
    }

    #[test]
    fn small_pattern_cells_have_no_seams() {
        let cell = |body: &str| {
            format!("<< /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1 /Matrix [0.96 0 0 -0.96 3.3 98.2] /Resources << >> /Length {} >>\nstream\n{body}\nendstream", body.len())
        };
        let res = "<< /Pattern << /P 5 0 R >> /ExtGState << /H << /ca 0.5 >> >> >>";
        let o = RenderOptions { overprint: Some(false), ..Default::default() };
        // A cell all of one colour gives that colour everywhere.
        let d = pdf(res, "/Pattern cs /P scn 10 10 80 80 re f", &[cell("0 0 1 rg 0 0 1 1 re f")]);
        assert!((12..88).all(|i| px(&d, o, i, 50) == [0, 0, 255] && px(&d, o, 50, i) == [0, 0, 255]));
        assert_eq!(px(&d, o, 5, 50), [255; 3]);
        let d = pdf(res, "/H gs /Pattern cs /P scn 10 10 80 80 re f", &[cell("0 0 1 rg 0 0 1 1 re f")]);
        assert!((12..88).all(|i| (126..=128).contains(&px(&d, o, i, 50)[0])));
        // Half of it: about half everywhere.
        let d = pdf(res, "/Pattern cs /P scn 10 10 80 80 re f", &[cell("0 g 0 0 0.5 1 re f")]);
        assert!((12..88).all(|i| (100..=156).contains(&px(&d, o, i, 50)[0])));
        // Turned by 90 degrees, its halves are above each other.
        let turned = RenderOptions { rotate: 90, ..o };
        assert!((12..88).all(|i| (100..=156).contains(&px(&d, turned, 50, i)[0])));
    }

    #[test]
    fn overprint_simulation() {
        let res = "<< /ExtGState << /OP << /OP true /op true /OPM 1 >> >> /ColorSpace << /S [/Separation /Spot /DeviceCMYK << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0 1 0] /N 1 >>] >> >>";
        let content = "1 0 0 0 k 0 0 100 100 re f /OP gs 0 1 0 0 k 0 0 50 100 re f 0 0 0 0 k 50 0 25 100 re f /S cs 1 scn 75 0 25 100 re f";
        let d = pdf(res, content, &[]);
        let on = RenderOptions { overprint: Some(true), ..Default::default() };
        let off = RenderOptions { overprint: Some(false), ..Default::default() };
        let auto = RenderOptions::default();
        let conv = |c: [f32; 4]| colorspace::cmyk8_to_rgb8((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8, (c[3] * 255.0) as u8);
        let near = |a: [u8; 3], b: [u8; 3]| (0..3).all(|i| (a[i] as i32 - b[i] as i32).abs() <= 3);
        // Cyan + overprinted magenta = blue; knocked out: magenta.
        assert!(near(px(&d, on, 25, 50), conv([1.0, 1.0, 0.0, 0.0])));
        assert!(near(px(&d, off, 25, 50), conv([0.0, 1.0, 0.0, 0.0])));
        // White overprinted with OPM 1 paints nothing.
        assert!(near(px(&d, on, 60, 50), conv([1.0, 0.0, 0.0, 0.0])));
        assert!(near(px(&d, off, 60, 50), [255, 255, 255]));
        // A spot colour prints over the cyan.
        assert!(near(px(&d, on, 90, 50), conv([1.0, 0.0, 1.0, 0.0])));
        // The page uses overprint, so it is simulated by default.
        assert_eq!(px(&d, auto, 25, 50), px(&d, on, 25, 50));
        // Where nothing is below, a spot colour is the one that its alternate says.
        let res = "<< /ExtGState << /OP << /OP true /op true /OPM 1 >> >> /ColorSpace << /S [/Separation /Spot /DeviceRGB << /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [0.13 0.5 0.53] /N 1 >>] >> >>";
        let d = pdf(res, "/OP gs /S cs 1 scn 0 0 100 100 re f", &[]);
        assert!(near(px(&d, on, 50, 50), [33, 128, 135]));
    }

    #[test]
    fn output_intent_profile() {
        let Ok(icc) = std::fs::read("/usr/share/color/icc/ghostscript/ps_cmyk.icc") else { return };
        let t = icc::IccTransform::from_bytes(&icc).unwrap();
        let expect = t.to_rgb8(&[0, 255, 255, 0]);
        let mut objs = vec![
            "<< /Type /Catalog /Pages 2 0 R /OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX /DestOutputProfile 5 0 R >>] >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>".into(),
            "<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".into(),
            "<< /Length 23 >>\nstream\n0 1 1 0 k 0 0 99 99 re f\nendstream".into(),
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.drain(..).enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        offs.push(out.len());
        out.extend_from_slice(format!("5 0 obj\n<< /N 4 /Length {} >>\nstream\n", icc.len()).as_bytes());
        out.extend_from_slice(&icc);
        out.extend_from_slice(b"\nendstream\nendobj\n");
        let x = out.len();
        out.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n").as_bytes());
        let d = Document::from_bytes(out).unwrap();
        assert_eq!(colorspace::output_intent(&d).unwrap().subtype, "GTS_PDFX");
        let p = px(&d, RenderOptions::default(), 50, 50);
        assert!((0..3).all(|i| (p[i] as i32 - expect[i] as i32).abs() <= 2), "{p:?} {expect:?}");
    }

    #[test]
    fn default_colour_spaces() {
        // /DefaultGray maps DeviceGray colours (here through a separation
        // to RGB); a default space with the wrong component count is ignored.
        let res = "<< /ColorSpace << /DefaultGray [/Separation /X /DeviceRGB << /FunctionType 2 /Domain [0 1] /C0 [0 0 0] /C1 [0 1 0] /N 1 >>] /DefaultCMYK [/Separation /Y /DeviceRGB << /FunctionType 2 /Domain [0 1] /C0 [0 0 0] /C1 [1 0 0] /N 1 >>] >> >>";
        let d = pdf(res, "1 g 0 0 50 100 re f 1 0 0 0 k 50 0 50 100 re f", &[]);
        assert_eq!(px(&d, RenderOptions::default(), 25, 50), [0, 255, 0]);
        let p = px(&d, RenderOptions::default(), 75, 50);
        assert!(p[0] < 100 && p[2] > 150, "{p:?}");
    }

    /// Calibrated colours go through their matrix and white point.
    #[test]
    fn calibrated_colours() {
        // The same as sRGB, then with red and green changed over.
        let srgb = "0.4124 0.2126 0.0193 0.3576 0.7152 0.1192 0.1805 0.0722 0.9505";
        let turned = "0.3576 0.7152 0.1192 0.4124 0.2126 0.0193 0.1805 0.0722 0.9505";
        for (m, want) in [(srgb, [255, 0, 0]), (turned, [0, 255, 0])] {
            let res = format!("<< /ColorSpace << /DefaultRGB [/CalRGB << /WhitePoint [0.9505 1 1.089] /Gamma [2.2 2.2 2.2] /Matrix [{m}] >>] >> >>");
            let p = px(&pdf(&res, "1 0 0 rg 0 0 100 100 re f", &[]), RenderOptions::default(), 50, 50);
            assert!((0..3).all(|i| (p[i] as i32 - want[i]).abs() < 12), "{p:?} {want:?}");
        }
    }

    /// `B` paints the fill and the stroke as one object.
    #[test]
    fn fill_and_stroke_are_one() {
        let res = "<< /ExtGState << /H << /ca 0.5 /CA 0.5 >> >> >>";
        let d = pdf(res, "/H gs 1 0 0 rg 0 0 1 RG 20 w 30 30 40 40 re B", &[]);
        let o = RenderOptions::default();
        let (inner, outer) = (px(&d, o, 35, 50), px(&d, o, 25, 50));
        assert_eq!(inner, outer);
        assert!(outer[2] > 250 && (outer[0] as i32 - 128).abs() < 3, "{outer:?}");
        assert_eq!(px(&d, o, 50, 50)[2], outer[0]);
    }

    /// The short name of a key counts in inline images with both.
    #[test]
    fn inline_image_keys() {
        for (a, b) in [("/W 1", "/Width 7"), ("/Width 7", "/W 1")] {
            let d = pdf("<< >>", &format!("100 0 0 100 0 0 cm BI {a} {b} /H 1 /Height 3 /CS /RGB /ColorSpace /DeviceGray /BPC 8 ID \x01\u{7f}\x01 EI"), &[]);
            let p = px(&d, RenderOptions::default(), 50, 50);
            assert_eq!(p, [1, 0x7f, 1]);
        }
    }

    #[test]
    fn cjk_fallback_without_embedded_font() {
        assert_eq!(fontsub::Cjk::from_ordering("Japan1"), Some(fontsub::Cjk::Japan));
        assert_eq!(fontsub::Cjk::from_ordering("GBK-EUC-H"), Some(fontsub::Cjk::Gb));
        assert_eq!(fontsub::Cjk::from_ordering("ETen-B5-H"), Some(fontsub::Cjk::Cns));
        assert_eq!(fontsub::Cjk::from_ordering("KSCms-UHC-H"), Some(fontsub::Cjk::Korea));
        for c in ['「', '、', '（', 'ー'] {
            assert_eq!(fontsub::vertical_form(c).and_then(fontsub::horizontal_form), Some(c));
        }
        // End to end, when the system has the CMaps and a CJK font.
        let Some(table) = crate::font::cmap::cid_to_unicode("Adobe-Japan1") else { return };
        if fontsub::load_cjk(fontsub::Cjk::Japan, true).is_none() || crate::font::cmap::load_system_cmap("90ms-RKSJ-H").is_none() {
            return;
        }
        let cid_of = |c: char| table.iter().position(|&u| u == c as u32).unwrap();
        let ident: String = "漢字".chars().map(|c| format!("{:04x}", cid_of(c))).collect();
        let sjis = "93fa967b8cea"; // 日本語 in Shift-JIS
        let content = format!("BT /F1 20 Tf 10 60 Td <{sjis}> Tj ET BT /F2 20 Tf 10 20 Td <{ident}> Tj ET");
        let font = |enc: &str, n: usize| {
            vec![
                format!("<< /Type /Font /Subtype /Type0 /BaseFont /MS-Mincho /Encoding /{enc} /DescendantFonts [{} 0 R] >>", n + 1),
                format!("<< /Type /Font /Subtype /CIDFontType0 /BaseFont /MS-Mincho /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 2 >> /FontDescriptor {} 0 R >>", n + 2),
                "<< /Type /FontDescriptor /FontName /MS-Mincho /Flags 6 /FontBBox [0 -141 1000 859] /ItalicAngle 0 /Ascent 859 /Descent -141 /CapHeight 700 /StemV 80 >>".to_string(),
            ]
        };
        let mut extra = font("90ms-RKSJ-H", 5);
        extra.extend(font("Identity-H", 8));
        let d = pdf("<< /Font << /F1 5 0 R /F2 8 0 R >> >>", &content, &extra);
        let text = crate::text::extract_text(&d.page(0).unwrap());
        assert!(text.contains("日本語") && text.contains("漢字"), "{text}");
        // The glyphs are drawn.
        let pix = render_page(&d.page(0).unwrap(), &RenderOptions::default()).unwrap();
        assert!(pix.data.iter().any(|&v| v < 128));
    }
}
