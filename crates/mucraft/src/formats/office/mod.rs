//! Office documents (ECMA-376): Word documents, spreadsheets and
//! presentations, laid out on the pages they are printed on.

pub mod abw;
pub mod bidi;
mod body;
mod book;
mod cfb;
mod chart;
mod claris;
mod corel;
mod deck;
mod doc;
mod doc6;
mod docx;
mod dom;
mod draw;
mod drawing;
mod escher;
mod flow;
mod extras;
pub mod fonts;
mod formula;
mod hwp;
mod iwork;
mod legacy;
pub mod locale;
mod locked;
mod math;
mod metafile;
mod numfmt;
pub(crate) mod odf;
mod package;
mod pocketexcel;
pub mod plain;
mod ppt;
mod ppt95;
mod preset;
mod props;
mod publisher;
mod quattro;
mod rtf;
mod slides;
mod star;
mod table;
mod tabular;
mod text;
mod uof;
mod uof2;
mod vector;
mod visio;
mod vsd;
pub mod word;
mod xls;
mod xlsb;
mod xlsx;

use super::zip::Zip;
use super::{Flow, PagedDocument};
use crate::error::{Error, Result};

/// The letter that a joining form stands for, other characters as they are.
pub(crate) fn plain_char(c: char) -> char {
    bidi::unshaped(c).unwrap_or(c)
}

/// Whether a zip archive is an Office document.
pub fn is_office(z: &Zip) -> bool {
    z.find("[Content_Types].xml").is_some() && (z.find("word/document.xml").is_some() || z.find("xl/workbook.xml").is_some() || z.find("ppt/presentation.xml").is_some() || z.find("_rels/.rels").is_some())
}

/// Opens a drawing (a metafile or the like) by its contents.
pub fn open_drawing(d: &[u8], ext: &str) -> Option<Box<dyn PagedDocument>> {
    Some(Box::new(vector::open(d, ext)?))
}

/// Opens an older document that is not a zip archive by its contents;
/// `None` when it is of no known kind.
pub fn open_old(d: &[u8], ext: &str, flow: &Flow) -> Option<Result<Box<dyn PagedDocument>>> {
    let word = |p, kind| Some(docx::open_made(p, kind, flow).map(|d| Box::new(d) as Box<dyn PagedDocument>));
    if rtf::is_rtf(d) {
        return word(rtf::read(d), "RTF");
    }
    // Some are packed as a whole.
    let packed = abw::gunzip(d);
    let plain = packed.as_deref().unwrap_or(d);
    if abw::is_abw(&String::from_utf8_lossy(&plain[..plain.len().min(2048)])) {
        return word(abw::read(plain.to_vec()), "ABW");
    }
    if visio::is_vdx(&String::from_utf8_lossy(&d[..d.len().min(2048)])) {
        return Some(visio::read(d.to_vec()).and_then(|p| slides::open(p, "ppt/presentation.xml", "VDX", flow)).map(|d| Box::new(d) as Box<dyn PagedDocument>));
    }
    if xls::is_bare(d) {
        return Some(xls::read(d, Default::default()).and_then(|p| xlsx::open(p, "xl/workbook.xml", "XLS", flow)));
    }
    if let Some((kind, p)) = corel::read(d) {
        return Some(p.and_then(|p| slides::open(p, "ppt/presentation.xml", kind, flow)).map(|d| Box::new(d) as Box<dyn PagedDocument>));
    }
    if hwp::is_hwp3(d) {
        return match hwp::read_hwp3(d) {
            Ok(p) => word(p, "HWP"),
            Err(e) => Some(Err(e)),
        };
    }
    if let Some((kind, p)) = legacy::read(d, ext) {
        return p.map_or_else(|e| Some(Err(e)), |p| word(p, kind));
    }
    if cfb::is_cfb(d) {
        let c = cfb::Cfb::open(d)?;
        if let Some(p) = locked::package(&c, &flow.password) {
            let zip = |d: Vec<u8>| Zip::open(d.into()).ok_or_else(|| Error::Syntax("bad zip archive".into()));
            return Some(p.and_then(zip).and_then(|z| open(z, flow)));
        }
        if c.has("WordDocument") {
            return match doc::read(&c, &flow.password) {
                Ok(p) => word(p, "DOC"),
                Err(e) => Some(Err(e)),
            };
        }
        if let Some(s) = c.stream("Workbook").or_else(|| c.stream("Book")) {
            let open = locked::workbook(&s, &flow.password);
            return Some(open.and_then(|o| xls::read(o.as_deref().unwrap_or(&s), c.summary())).and_then(|p| xlsx::open(p, "xl/workbook.xml", "XLS", flow)));
        }
        if c.stream("FileHeader").is_some_and(|h| h.starts_with(b"HWP Document File")) {
            return match hwp::read_hwp(&c) {
                Ok(p) => word(p, "HWP"),
                Err(e) => Some(Err(e)),
            };
        }
        if c.has("StarWriterDocument") {
            return star::writer(&c).and_then(|p| word(p, "SDW"));
        }
        if c.has("StarDrawDocument3") {
            return star::draw(&c).map(|p| slides::open(p, "ppt/presentation.xml", "SDA", flow).map(|d| Box::new(d) as Box<dyn PagedDocument>));
        }
        if c.has("StarCalcDocument") {
            return star::calc(&c).map(|p| xlsx::open(p, "xl/workbook.xml", "SDC", flow));
        }
        if c.has("StarMathDocument") {
            return Some(star::math(&c).ok_or_else(|| Error::Unsupported("this version of StarMath".into())).and_then(|x| odf::open_flat(x.as_bytes(), flow)));
        }
        if let Some(p) = legacy::works::read_cfb(&c) {
            return word(p, "WPS");
        }
        if publisher::is_publisher(&c) {
            return Some(publisher::read(&c).and_then(|p| slides::open(p, "ppt/presentation.xml", "PUB", flow)).map(|d| Box::new(d) as Box<dyn PagedDocument>));
        }
        if c.has("VisioDocument") {
            return Some(vsd::open(&c).and_then(|p| slides::open(p, "ppt/presentation.xml", "VSD", flow)).map(|d| Box::new(d) as Box<dyn PagedDocument>));
        }
        if let Some(s) = c.stream("PowerPoint Document") {
            let p = if ppt95::is_old(&s) { ppt95::read(&c, &s) } else { ppt::read(&c, flow.hidden_slides, &flow.password) };
            return Some(p.and_then(|p| slides::open(p, "ppt/presentation.xml", "PPT", flow)).map(|d| Box::new(d) as Box<dyn PagedDocument>));
        }
        // Quattro Pro 7 and later, and Works 4.
        let p = match c.stream("PerfectOffice_MAIN").or_else(|| c.stream("NativeContent_MAIN")) {
            Some(s) => quattro::read(&s),
            None => c.stream("MN0").and_then(|s| tabular::read(&s, "")),
        };
        return p.map(|(kind, p)| xlsx::open(p, "xl/workbook.xml", kind, flow));
    }
    if pocketexcel::is_pxl(d) {
        return Some(pocketexcel::read(d).and_then(|p| xlsx::open(p, "xl/workbook.xml", "PXL", flow)));
    }
    if claris::is_claris(d) {
        return match claris::read(d) {
            Ok(p) if p.part("word/document.xml").is_some() => word(p, "CWK"),
            p => Some(p.and_then(|p| xlsx::open(p, "xl/workbook.xml", "CWK", flow))),
        };
    }
    if let Some((kind, p)) = quattro::read(d).or_else(|| tabular::read(d, ext)) {
        return Some(xlsx::open(p, "xl/workbook.xml", kind, flow));
    }
    None
}

/// Whether a zip archive is a Hangul document.
pub fn is_hwpx(z: &Zip) -> bool {
    hwp::is_hwpx(z)
}

pub fn open_hwpx(z: Zip, flow: &Flow) -> Result<Box<dyn PagedDocument>> {
    Ok(Box::new(docx::open_made(hwp::read_hwpx(&z)?, "HWPX", flow)?))
}

/// Whether a file begins as one of the Unified Office Format.
pub fn is_uof(head: &str) -> bool {
    uof::is_uof(head)
}

pub fn open_uof(d: &[u8], flow: &Flow) -> Result<Box<dyn PagedDocument>> {
    match uof::read(d.to_vec()) {
        Some(uof::Made::Text(p)) => Ok(Box::new(docx::open_made(p, "UOT", flow)?)),
        Some(uof::Made::Sheets(p)) => xlsx::open(p, "xl/workbook.xml", "UOS", flow),
        Some(uof::Made::Slides(p)) => Ok(Box::new(slides::open(p, "ppt/presentation.xml", "UOP", flow)?)),
        None => Err(Error::Unsupported("this document of the Unified Office Format".into())),
    }
}

/// Whether a zip archive is a document of version 2 of that format.
pub fn is_uof2(z: &Zip) -> bool {
    uof2::is_uof(z)
}

pub fn open_uof2(z: Zip, flow: &Flow) -> Result<Box<dyn PagedDocument>> {
    open_uof(&uof2::flat(&z), flow)
}

/// Whether a zip archive is a document of Apple Pages, Numbers or Keynote.
pub fn is_iwork(z: &Zip) -> bool {
    iwork::is_iwork(z)
}

pub fn open_iwork(z: Zip, flow: &Flow) -> Result<Box<dyn PagedDocument>> {
    iwork::open(z, flow)
}

/// Whether a zip archive is a drawing of CorelDRAW X4 or later.
pub fn is_cdr(z: &Zip) -> bool {
    corel::main_part(z).is_some()
}

pub fn open_cdr(z: Zip, flow: &Flow) -> Result<Box<dyn PagedDocument>> {
    Ok(Box::new(slides::open(corel::read_zip(&z)?, "ppt/presentation.xml", "CDR", flow)?))
}

pub fn open(z: Zip, flow: &Flow) -> Result<Box<dyn PagedDocument>> {
    let p = package::Package::new(z);
    let main = p.main_part().ok_or_else(|| Error::Unsupported("Office package without a document".into()))?;
    if main.ends_with(".bin") {
        return xlsx::open(xlsb::read(p, &main)?, "xl/workbook.xml", "XLSB", flow);
    }
    let root = p.xml(&main).map(|d| d.root().name().to_string()).unwrap_or_default();
    match root.as_str() {
        "document" => Ok(Box::new(docx::open(p, &main, flow)?)),
        "VisioDocument" => Ok(Box::new(slides::open(visio::open(&p, &main)?, "ppt/presentation.xml", "VSDX", flow)?)),
        "presentation" => Ok(Box::new(slides::open(p, &main, "PPTX", flow)?)),
        "workbook" => xlsx::open(p, &main, "XLSX", flow),
        _ => Err(Error::Unsupported("this kind of Office document".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::draw::{Draw, OfficeDocument};
    use super::*;
    use crate::geom::Matrix;

    /// A zip archive of stored entries.
    pub(super) fn zip(files: &[(&str, &str)]) -> Zip {
        let files: Vec<(&str, &[u8])> = files.iter().map(|f| (f.0, f.1.as_bytes())).collect();
        Zip::open(zip_of(&files).into()).unwrap()
    }

    pub(super) fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let (mut out, mut dir) = (Vec::new(), Vec::new());
        for (name, data) in files {
            let mut head = Vec::new();
            for v in [20u16, 0, 0, 0, 0] {
                head.extend(v.to_le_bytes());
            }
            let n = data.len() as u32;
            head.extend([crate::filter::checksum::crc32(data), n, n].iter().flat_map(|v| v.to_le_bytes()));
            head.extend((name.len() as u16).to_le_bytes());
            head.extend([0, 0]);
            let at = out.len() as u32;
            out.extend(b"PK\x03\x04");
            out.extend(&head);
            out.extend(name.bytes());
            out.extend(*data);
            dir.extend(b"PK\x01\x02\x14\x00");
            dir.extend(&head);
            dir.extend([0u8; 10]);
            dir.extend(at.to_le_bytes());
            dir.extend(name.bytes());
        }
        let at = out.len() as u32;
        out.extend(&dir);
        out.extend(b"PK\x05\x06\0\0\0\0");
        out.extend([files.len() as u16; 2].iter().flat_map(|v| v.to_le_bytes()));
        out.extend((dir.len() as u32).to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend([0, 0]);
        out
    }

    #[test]
    fn pictures_in_documents_are_no_pages() {
        let what = |f: &[(&str, &str)]| crate::formats::image_doc::not_pictures(&zip(f));
        assert!(what(&[("a/1.JPG", ""), ("a/2.png", ""), ("ComicInfo.xml", ""), ("a/.DS_Store", "")]).is_none());
        assert!(what(&[("index.apxl", ""), ("QuickLook/Thumbnail.jpg", "")]).unwrap().contains("Apple"));
        assert!(what(&[("Index/Document.iwa", ""), ("preview.jpg", "")]).unwrap().contains("Apple"));
        assert!(what(&[("content/data.bin", ""), ("preview.png", "")]).is_some());
    }

    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

    fn docx(body: &str, more: &[(&str, &str)]) -> OfficeDocument {
        docx_with(body, more, &Flow::default())
    }

    fn docx_with(body: &str, more: &[(&str, &str)], flow: &Flow) -> OfficeDocument {
        let doc = format!("<w:document><w:body>{body}</w:body></w:document>");
        let rels: String = more
            .iter()
            .enumerate()
            .map(|(i, (n, _))| format!("<Relationship Id='r{i}' Type='{REL}/{}' Target='{n}'/>", n.split('.').next().unwrap().trim_end_matches(char::is_numeric)))
            .collect();
        let rels = format!("<Relationships>{rels}</Relationships>");
        let names: Vec<String> = more.iter().map(|m| format!("word/{}", m.0)).collect();
        let mut files = vec![("word/document.xml", doc.as_str()), ("word/_rels/document.xml.rels", rels.as_str())];
        files.extend(names.iter().map(|n| n.as_str()).zip(more.iter().map(|m| m.1)));
        docx::open(package::Package::new(zip(&files)), "word/document.xml", flow).unwrap()
    }

    #[test]
    fn changes_comments_and_fields_as_asked() {
        let run = |t: &str| format!("<w:r><w:t xml:space='preserve'>{t}</w:t></w:r>");
        let body = format!(
            "<w:p>{}<w:del w:author='Ann'><w:r><w:delText>100</w:delText></w:r></w:del><w:ins w:author='Bob'>{}</w:ins><w:r><w:commentReference w:id='4'/></w:r></w:p>\
             <w:p><w:pPr><w:rPr><w:del w:author='Ann'/></w:rPr></w:pPr><w:del w:author='Ann'><w:r><w:delText>gone</w:delText></w:r></w:del></w:p>\
             <w:p>{}<w:sdt><w:sdtPr><w:alias w:val='City'/><w:dropDownList><w:listItem w:displayText='Paris'/><w:listItem w:displayText='Rome'/></w:dropDownList></w:sdtPr><w:sdtContent>{}</w:sdtContent></w:sdt></w:p>\
             <w:p><w:r><w:fldChar w:fldCharType='begin'><w:ffData><w:name w:val='Old'/><w:enabled/><w:textInput><w:maxLength w:val='12'/></w:textInput></w:ffData></w:fldChar></w:r><w:r><w:instrText> FORMTEXT </w:instrText></w:r><w:r><w:fldChar w:fldCharType='separate'/></w:r>{}<w:r><w:fldChar w:fldCharType='end'/></w:r></w:p>{PAGE}",
            run("costs "), run("120"), run("in "), run("Rome"), run("typed"),
        );
        let more = [("comments.xml", "<w:comments><w:comment w:id='4' w:author='Eve' w:date='2026-01-02T03:04:05Z'><w:p><w:r><w:t>Too</w:t></w:r></w:p><w:p><w:r><w:t>much</w:t></w:r></w:p></w:comment></w:comments>")];
        let text = |f: &Flow| docx_with(&body, &more, f).page_text(0);
        assert_eq!(text(&Flow::default()).trim(), "costs 120\nin Rome\ntyped");
        assert_eq!(text(&Flow { tracked: true, ..Default::default() }).trim(), "costs 100120\ngone\nin Rome\ntyped");
        let d = docx_with(&body, &more, &Flow { comments: true, ..Default::default() });
        let c = d.comments(0);
        assert_eq!((c.len(), &c[0].1.author[..], &c[0].1.text[..]), (1, "Eve", "Too\nmuch"));
        assert!(c[0].0.0 > 80.0 && docx(&body, &more).comments(0).is_empty());
        // Beside the page, which gets smaller.
        let d = docx_with(&body, &more, &Flow { margin_comments: true, ..Default::default() });
        assert!(d.page_text(0).contains("much") && d.comments(0).is_empty());
        // A field's text goes into the field, also when it looks as the
        // text before it.
        let d = docx_with(&body, &more, &Flow { fields: true, ..Default::default() });
        assert_eq!(d.page_text(0).trim(), "costs 120\nin");
        let f = d.fields(0);
        assert_eq!(f.iter().map(|f| (&f.name[..], &f.value[..])).collect::<Vec<_>>(), [("City", "Rome"), ("Old", "typed")]);
        assert_eq!((f[0].kind, &f[0].options[..], f[1].most), (crate::formats::FieldKind::Choice { edit: false }, &["Paris".to_string(), "Rome".to_string()][..], Some(12)));
        assert!(f[0].rect.x0 > 55.0 && f[0].rect.y1 < f[1].rect.y0 + 1.0);
    }

    #[test]
    fn paper_and_blank_pages_as_asked() {
        let odd = |t: &str| format!("<w:p><w:pPr><w:sectPr><w:type w:val='oddPage'/></w:sectPr></w:pPr><w:r><w:t>{t}</w:t></w:r></w:p>");
        let body = odd("one") + &odd("two") + "<w:sectPr><w:type w:val='oddPage'/></w:sectPr>";
        let pages = |f: &Flow| docx_with(&body, &[], f).page_count();
        assert_eq!((pages(&Flow::default()), pages(&Flow { no_blank: true, ..Default::default() })), (5, 3));
        let d = docx_with(&body, &[], &Flow { sheet: Some((300.0, 400.0)), landscape: true, ..Default::default() });
        assert_eq!(d.page_size(0), (400.0, 300.0));
    }

    /// Position of the text that starts so, on a page.
    fn find(d: &OfficeDocument, page: usize, text: &str) -> (f32, f32) {
        fn go(items: &[Draw], m: &Matrix, text: &str) -> Option<(f32, f32)> {
            items.iter().find_map(|d| match d {
                Draw::Text { x, y, frag } if frag.text.starts_with(text) => Some(m.transform_xy(*x, *y)),
                Draw::Group { m: g, items, .. } => go(items, &g.concat(m), text),
                _ => None,
            })
        }
        go(&d.pages[page].items, &Matrix::IDENTITY, text).unwrap_or_else(|| panic!("no {text:?} on page {page}:\n{}", d.page_text(page)))
    }

    const PAGE: &str = "<w:sectPr><w:pgSz w:w='6000' w:h='4000'/><w:pgMar w:top='600' w:right='600' w:bottom='600' w:left='1000' w:header='200' w:footer='200'/></w:sectPr>";

    fn p(text: &str) -> String {
        format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
    }

    #[test]
    fn word_pages_margins_and_breaks() {
        let d = docx(&format!("{}<w:p><w:r><w:t>two</w:t><w:br w:type='page'/><w:t>three</w:t></w:r></w:p>{PAGE}", p("one")), &[]);
        assert_eq!((d.pages.len(), d.pages[0].size), (2, (300.0, 200.0)));
        let (x, y) = find(&d, 0, "one");
        assert!(x == 50.0 && y > 30.0 && y < 45.0, "{x} {y}");
        assert!(find(&d, 0, "two").1 > y + 8.0);
        assert!((find(&d, 1, "three").1 - y).abs() < 0.01);
        // As many lines as fit, and no page for nothing.
        let d = docx(&format!("{}{PAGE}", p("x").repeat(30)), &[]);
        assert!(d.pages.len() >= 2 && d.pages.len() <= 4, "{}", d.pages.len());
        // The end of a paragraph stays before the break, or as in Word 2003
        // is on the new page; the break alone takes no room there.
        let br = "<w:p><w:r><w:br w:type='page'/></w:r></w:p>";
        let full = (1..20).take_while(|n| docx(&format!("{}{PAGE}", p("x").repeat(*n)), &[]).pages.len() == 1).last().unwrap();
        let old = [("settings.xml", "<w:settings><w:compat><w:splitPgBreakAndParaMark/></w:compat></w:settings>")];
        for (parts, pages, down) in [(&[][..], 3, false), (&old[..], 2, true)] {
            let d = docx(&format!("{}{br}{}{PAGE}", p("one"), p("two")), parts);
            assert_eq!((d.pages.len(), find(&d, 1, "two").1 > y + 8.0), (2, down));
            let cell = format!("<w:tbl><w:tr><w:tc>{br}{}</w:tc></w:tr></w:tbl>", p("in"));
            let d = docx(&format!("{cell}{PAGE}"), parts);
            assert!(find(&d, 0, "in").1 < y + 20.0);
            let d = docx(&format!("{}{br}{}{PAGE}", p("x").repeat(full), p("two")), parts);
            assert_eq!(d.pages.len(), pages);
        }
    }

    #[test]
    fn word_lists_headers_and_notes() {
        let numbering = "<w:numbering><w:abstractNum w:abstractNumId='1'><w:lvl w:ilvl='0'><w:start w:val='3'/><w:numFmt w:val='decimal'/><w:lvlText w:val='%1.'/><w:pPr><w:ind w:left='400' w:hanging='400'/></w:pPr></w:lvl></w:abstractNum><w:num w:numId='1'><w:abstractNumId w:val='1'/></w:num></w:numbering>";
        let header = "<w:hdr><w:p><w:r><w:fldChar w:fldCharType='begin'/></w:r><w:r><w:instrText> page </w:instrText></w:r><w:r><w:fldChar w:fldCharType='separate'/></w:r><w:r><w:t>9</w:t></w:r><w:r><w:fldChar w:fldCharType='end'/></w:r><w:r><w:t xml:space='preserve'> of </w:t></w:r><w:fldSimple w:instr='NumPages'><w:r><w:t>9</w:t></w:r></w:fldSimple></w:p></w:hdr>";
        let notes = "<w:footnotes><w:footnote w:id='7'><w:p><w:r><w:footnoteRef/></w:r><w:r><w:t>the note</w:t></w:r></w:p></w:footnote></w:footnotes>";
        let item = |t: &str| format!("<w:p><w:pPr><w:numPr><w:ilvl w:val='0'/><w:numId w:val='1'/></w:numPr></w:pPr><w:r><w:t>{t}</w:t></w:r></w:p>");
        let sect = PAGE.replacen("<w:sectPr>", "<w:sectPr><w:headerReference w:type='default' r:id='r1'/>", 1);
        let d = docx(
            &format!("{}{}<w:p><w:r><w:t>text</w:t></w:r><w:r><w:footnoteReference w:id='7'/></w:r><w:r><w:br w:type='page'/></w:r></w:p>{}{sect}", item("aa"), item("bb"), p("last")),
            &[("numbering.xml", numbering), ("header1.xml", header), ("footnotes.xml", notes)],
        );
        assert_eq!(d.pages.len(), 2);
        let t = d.page_text(0);
        assert!(t.starts_with("1 of 2\n"), "{t}");
        assert!(t.contains("3.") && t.contains("4."), "{t}");
        assert!(d.page_text(1).starts_with("2 of 2\n"));
        assert_eq!(find(&d, 0, "aa").0, 70.0);
        // The note stands at the bottom, its number is that of the reference.
        let (_, y) = find(&d, 0, "1the note");
        assert!(y > 155.0 && y < 170.0, "{y}");
        // A long one begins on the page of its reference and goes on after it.
        let long: String = (0..12).map(|i| p(&format!("n{i}."))).collect();
        let notes = format!("<w:footnotes><w:footnote w:id='7'>{long}</w:footnote></w:footnotes>");
        let d = docx(&format!("{}<w:p><w:r><w:t>text</w:t></w:r><w:r><w:footnoteReference w:id='7'/></w:r></w:p>{}{PAGE}", p("up").repeat(3), p("down")), &[("footnotes.xml", &notes)]);
        assert_eq!(d.pages.len(), 2);
        assert!(d.page_text(0).contains("n0.") && !d.page_text(0).contains("n11.") && !d.page_text(0).contains("down"));
        assert!(d.page_text(1).contains("n11.") && !d.page_text(1).contains("n0.") && d.page_text(1).starts_with("down"));
        // A high header moves the text down only on its own pages.
        let high = format!("<w:hdr>{}</w:hdr>", p("high").repeat(6));
        let sect = PAGE.replacen("<w:sectPr>", "<w:sectPr><w:headerReference w:type='first' r:id='r0'/><w:titlePg/>", 1);
        let d = docx(&format!("{}<w:p><w:r><w:br w:type='page'/><w:t>two</w:t></w:r></w:p>{sect}", p("one")), &[("header1.xml", &high)]);
        assert!(find(&d, 0, "one").1 > 80.0 && find(&d, 1, "two").1 < 45.0);
    }

    #[test]
    fn word_tables() {
        let cell = |t: &str, pr: &str| format!("<w:tc><w:tcPr><w:tcW w:w='1000' w:type='dxa'/>{pr}</w:tcPr>{}</w:tc>", p(t));
        let table = format!(
            "<w:tbl><w:tblPr><w:tblBorders><w:top w:val='single' w:sz='8'/><w:insideH w:val='single' w:sz='8'/></w:tblBorders></w:tblPr><w:tblGrid><w:gridCol w:w='1000'/><w:gridCol w:w='2000'/></w:tblGrid><w:tr>{}{}</w:tr><w:tr>{}{}</w:tr><w:tr><w:trPr><w:trHeight w:val='600'/></w:trPr>{}</w:tr></w:tbl>",
            cell("a", "<w:vMerge w:val='restart'/>"),
            cell("b", "<w:shd w:val='clear' w:fill='000000'/>"),
            cell("", "<w:vMerge/>"),
            cell("c", ""),
            cell("wide", "<w:gridSpan w:val='2'/><w:vAlign w:val='bottom'/>")
        );
        let d = docx(&format!("{table}{}{PAGE}", p("after")), &[]);
        let (a, b, c, w, e) = (find(&d, 0, "a"), find(&d, 0, "b"), find(&d, 0, "c"), find(&d, 0, "wide"), find(&d, 0, "after"));
        assert!((b.0 - a.0 - 50.0).abs() < 0.01 && a.1 == b.1);
        assert!(c.0 == b.0 && c.1 > b.1 + 9.0);
        assert!(w.0 == a.0 && w.1 > c.1 + 20.0 && e.1 > w.1);
        // Automatic colour on black is white.
        fn color(items: &[Draw], t: &str) -> Option<[u8; 3]> {
            items.iter().find_map(|d| match d {
                Draw::Text { frag, .. } if frag.text == t => Some(frag.style.color),
                Draw::Group { items, .. } => color(items, t),
                _ => None,
            })
        }
        assert_eq!((color(&d.pages[0].items, "b"), color(&d.pages[0].items, "c")), (Some([255; 3]), Some([0; 3])));
        // Long tables go over pages, their first row again on each.
        let rows: String = (0..40).map(|i| format!("<w:tr>{}{}</w:tr>", cell(&format!("r{i}"), ""), cell("x", ""))).collect();
        let d = docx(&format!("<w:tbl><w:tr><w:trPr><w:tblHeader/></w:trPr>{}{}</w:tr>{rows}</w:tbl>{PAGE}", cell("Head", ""), cell("H2", "")), &[]);
        assert!(d.pages.len() > 2);
        assert!((0..d.pages.len()).all(|i| d.page_text(i).starts_with("Head")));
    }

    #[test]
    fn word_floating_objects() {
        let shape = "<w:r><w:drawing><wp:anchor behindDoc='0' distL='0' distR='0' distT='0' distB='0'><wp:positionH relativeFrom='page'><wp:posOffset>127000</wp:posOffset></wp:positionH><wp:positionV relativeFrom='page'><wp:align>bottom</wp:align></wp:positionV><wp:extent cx='1270000' cy='254000'/><wp:wrapNone/><a:graphic><a:graphicData><wps:wsp><wps:spPr><a:prstGeom prst='rect'/></wps:spPr><wps:txbx><w:txbxContent><w:p><w:r><w:t>inside</w:t></w:r></w:p></w:txbxContent></wps:txbx><wps:bodyPr lIns='0' tIns='0'/></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>";
        let d = docx(&format!("<w:p>{shape}<w:r><w:t>text</w:t></w:r></w:p>{PAGE}"), &[]);
        let (x, y) = find(&d, 0, "inside");
        assert!(x == 10.0 && y > 185.0 && y < 195.0, "{x} {y}");
        // Text goes around a square object at the left.
        let square = shape.replace("wrapNone", "wrapSquare").replace("relativeFrom='page'><wp:posOffset>127000", "relativeFrom='column'><wp:posOffset>0").replace("relativeFrom='page'><wp:align>bottom</wp:align>", "relativeFrom='paragraph'><wp:posOffset>0</wp:posOffset>");
        let d = docx(&format!("<w:p>{square}<w:r><w:t>text</w:t></w:r></w:p>{}{}{PAGE}", p("more"), p("under")), &[]);
        assert_eq!((find(&d, 0, "text").0, find(&d, 0, "under").0), (150.0, 50.0));
        // Nothing stands beside this one, but it is not in the way of text
        // indented by its width.
        let alone = square.replace("wrapSquare", "wrapTopAndBottom");
        let d = docx(&format!("<w:p><w:pPr><w:ind w:left='2000'/></w:pPr>{alone}<w:r><w:t>text</w:t></w:r></w:p>{}{PAGE}", p("more")), &[]);
        assert!(find(&d, 0, "text").1 < 45.0 && find(&d, 0, "more").1 > 55.0);
        // One that has no room above the page's end takes its text along.
        let tall = alone.replace("cy='254000'", "cy='1016000'");
        let d = docx(&format!("{}<w:p>{tall}<w:r><w:t>text</w:t></w:r></w:p>{PAGE}", p("first").repeat(5)), &[]);
        assert_eq!(d.pages.len(), 2);
        assert!(find(&d, 1, "text").1 > find(&d, 1, "inside").1 + 60.0);
    }

    #[test]
    fn leaders_are_those_of_the_stop() {
        let tabs = "<w:pPr><w:tabs><w:tab w:val='left' w:pos='600'/><w:tab w:val='left' w:pos='1400' w:leader='dot'/></w:tabs></w:pPr>";
        let d = docx(&format!("<w:p>{tabs}<w:r><w:t>a</w:t><w:tab/><w:t>b</w:t><w:tab/><w:t>c</w:t></w:r></w:p>{PAGE}"), &[]);
        fn dots(items: &[Draw], out: &mut Vec<bool>) {
            for d in items {
                match d {
                    Draw::Text { frag, .. } if frag.text == "\t" => out.push(!frag.glyphs.is_empty()),
                    Draw::Group { items, .. } => dots(items, out),
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        dots(&d.pages[0].items, &mut out);
        assert_eq!(out.iter().filter(|d| **d).count(), 1, "{out:?}");
        assert!(find(&d, 0, "c").0 - find(&d, 0, "b").0 == 40.0);
    }

    /// Opens a presentation with one slide, its layout and its master.
    fn pptx(slide: &str, layout: &str, master: &str) -> OfficeDocument {
        pptx_with(slide, layout, master, &Flow::default())
    }

    fn pptx_with(slide: &str, layout: &str, master: &str, flow: &Flow) -> OfficeDocument {
        let sheet = |n: &str, body: &str| format!("<p:{n}><p:cSld><p:spTree>{body}</p:spTree></p:cSld></p:{n}>");
        let rel = |kind: &str, target: &str| format!("<Relationships><Relationship Id='r1' Type='{REL}/{kind}' Target='{target}'/></Relationships>");
        let files = [
            ("ppt/presentation.xml", "<p:presentation><p:sldIdLst><p:sldId id='256' r:id='r1'/></p:sldIdLst><p:sldSz cx='5080000' cy='2540000'/></p:presentation>".to_string()),
            ("ppt/_rels/presentation.xml.rels", rel("slide", "slides/s1.xml").replace("</Rel", &format!("<Relationship Id='a' Type='{REL}/commentAuthors' Target='a.xml'/></Rel"))),
            ("ppt/a.xml", "<p:cmAuthorLst><p:cmAuthor id='7' name='Ann'/></p:cmAuthorLst>".into()),
            ("ppt/slides/s1.xml", sheet("sld", slide)),
            ("ppt/slides/_rels/s1.xml.rels", rel("slideLayout", "../l1.xml").replace("</Rel", &format!("<Relationship Id='n' Type='{REL}/notesSlide' Target='../n.xml'/><Relationship Id='c' Type='{REL}/comments' Target='../c.xml'/></Rel"))),
            ("ppt/n.xml", sheet("notes", "<p:sp><p:spPr><a:xfrm><a:off x='0' y='3810000'/><a:ext cx='2540000' cy='1270000'/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>Say this</a:t></a:r></a:p></p:txBody></p:sp>")),
            ("ppt/c.xml", "<p:cmLst><p:cm authorId='7' dt='2026'><p:pos x='80' y='160'/><p:text>Here</p:text></p:cm></p:cmLst>".into()),
            ("ppt/l1.xml", sheet("sldLayout", layout)),
            ("ppt/_rels/l1.xml.rels", rel("slideMaster", "m1.xml")),
            ("ppt/m1.xml", sheet("sldMaster", master).replace("</p:sldMaster>", "<p:txStyles><p:titleStyle><a:lvl1pPr algn='r'><a:defRPr sz='2000'/></a:lvl1pPr></p:titleStyle></p:txStyles></p:sldMaster>")),
        ];
        let files: Vec<(&str, &str)> = files.iter().map(|f| (f.0, f.1.as_str())).collect();
        slides::open(package::Package::new(zip(&files)), "ppt/presentation.xml", "PPTX", flow).unwrap()
    }

    #[test]
    fn slides_inherit_place_and_style() {
        let title = |pr: &str, text: &str| format!("<p:sp><p:nvSpPr><p:cNvPr id='2'/><p:nvPr><p:ph type='title'/></p:nvPr></p:nvSpPr><p:spPr>{pr}</p:spPr><p:txBody><a:bodyPr lIns='0' tIns='0' rIns='0'/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>");
        let place = "<a:xfrm><a:off x='1270000' y='635000'/><a:ext cx='2540000' cy='635000'/></a:xfrm>";
        let plain = "<p:sp><p:nvSpPr><p:cNvPr id='9'/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x='0' y='0'/><a:ext cx='1270000' cy='254000'/></a:xfrm></p:spPr><p:txBody><a:bodyPr lIns='0' tIns='0'/><a:p><a:r><a:t>logo</a:t></a:r></a:p></p:txBody></p:sp>";
        let d = pptx(&title("", "Hello"), &title(place, "Click to add"), plain);
        assert_eq!(d.pages[0].size, (400.0, 200.0));
        let t = d.page_text(0);
        assert!(t.contains("Hello") && t.contains("logo") && !t.contains("Click"), "{t}");
        // Right-aligned in the layout's box, in the master's size.
        let (x, y) = find(&d, 0, "Hello");
        assert!(x > 240.0 && x < 270.0 && y > 60.0 && y < 75.0, "{x} {y}");
        assert_eq!(find(&d, 0, "logo").0, 0.0);
    }

    #[test]
    fn slide_tables_and_bullets() {
        let cell = |t: &str| format!("<a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>{t}</a:t></a:r></a:p></a:txBody><a:tcPr/></a:tc>");
        let table = format!("<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id='4'/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x='127000' y='127000'/><a:ext cx='2540000' cy='508000'/></p:xfrm><a:graphic><a:graphicData><a:tbl><a:tblPr/><a:tblGrid><a:gridCol w='1270000'/><a:gridCol w='1270000'/></a:tblGrid><a:tr h='254000'>{}{}</a:tr><a:tr h='254000'>{}{}</a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>", cell("a"), cell("b"), cell("c"), cell("d"));
        let item = |t: &str| format!("<a:p><a:pPr marL='254000' indent='-254000'><a:buAutoNum type='romanLcParenR'/></a:pPr><a:r><a:t>{t}</a:t></a:r></a:p>");
        let list = format!("<p:sp><p:nvSpPr><p:cNvPr id='5'/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x='0' y='1270000'/><a:ext cx='2540000' cy='1270000'/></a:xfrm></p:spPr><p:txBody><a:bodyPr lIns='0'/>{}{}</p:txBody></p:sp>", item("one"), item("two"));
        let d = pptx(&format!("{table}{list}"), "", "");
        let (a, b, c) = (find(&d, 0, "a"), find(&d, 0, "b"), find(&d, 0, "c"));
        assert!((b.0 - a.0 - 100.0).abs() < 0.01 && a.1 == b.1 && c.1 > a.1 + 19.0);
        assert_eq!(find(&d, 0, "two").0, 20.0);
        assert!(d.page_text(0).contains("ii)"));
    }

    #[test]
    fn slides_with_what_belongs_to_them() {
        let none = |f: Flow| pptx_with("", "", "", &f);
        let d = none(Flow { notes: true, comments: true, ..Default::default() });
        assert_eq!((d.page_count(), d.page_size(0), d.page_size(1)), (2, (400.0, 200.0), (540.0, 720.0)));
        assert!(d.page_text(1).contains("Say this") && !d.page_text(0).contains("Say this"));
        let c = d.comments(0);
        assert_eq!((c.len(), c[0].0, &c[0].1.author[..], &c[0].1.text[..]), (1, (10.0, 20.0), "Ann", "Here"));
        let d = none(Flow { notes: true, only_notes: true, ..Default::default() });
        assert_eq!((d.page_count(), d.page_size(0), d.comments(0).len()), (1, (540.0, 720.0), 0));
        // On other paper as large as there is room for.
        assert_eq!(none(Flow { sheet: Some((100.0, 100.0)), ..Default::default() }).page_size(0), (100.0, 100.0));
    }

    fn xlsx(sheet: &str, styles: &str) -> Box<dyn PagedDocument> {
        xlsx_with(sheet, styles, &Flow::default())
    }

    #[test]
    fn sheets_by_the_habits_of_a_place() {
        let styles = "<numFmts><numFmt numFmtId='164' formatCode='dddd, d mmmm'/><numFmt numFmtId='165' formatCode='[$-409]d mmmm 0.0'/></numFmts><fonts><font><sz val='11'/></font></fonts><cellXfs><xf/><xf numFmtId='4'/><xf numFmtId='14'/><xf numFmtId='7'/><xf numFmtId='164'/><xf numFmtId='165'/></cellXfs>";
        let row = |r: u32, s: u32, v: f64| format!("<row r='{r}'><c r='A{r}' s='{s}'><v>{v}</v></c></row>");
        let cells = [(0, 2.5), (1, 1234567.891), (2, 46030.0), (3, -1234.5), (4, 46030.0), (5, 46030.0)];
        let sheet = format!("<cols><col min='1' max='1' width='40'/></cols><sheetData>{}</sheetData>", cells.iter().enumerate().map(|(i, c)| row(i as u32 + 1, c.0, c.1)).collect::<String>());
        let text = |l: &str| xlsx_with(&sheet, styles, &Flow { locale: l.into(), ..Default::default() }).page_text(0).trim().replace('\u{A0}', " ");
        assert_eq!(text(""), "2.5\n1,234,567.89\n1/8/2026\n-$1,234.50\nThursday, 8 January\n8 January 0.0");
        // A format in a language of its own stays as it is.
        assert_eq!(text("de-DE"), "2,5\n1.234.567,89\n08.01.2026\n-1.234,50 €\nDonnerstag, 8 Januar\n8 January 0.0");
    }

    fn xlsx_with(sheet: &str, styles: &str, flow: &Flow) -> Box<dyn PagedDocument> {
        let book = "<workbook><sheets><sheet name='S' sheetId='1' r:id='r1'/></sheets></workbook>";
        let rels = format!("<Relationships><Relationship Id='r1' Type='{REL}/worksheet' Target='s.xml'/><Relationship Id='r2' Type='{REL}/styles' Target='st.xml'/></Relationships>");
        let sheet = format!("<worksheet>{sheet}</worksheet>");
        let styles = format!("<styleSheet>{styles}</styleSheet>");
        xlsx::open(package::Package::new(zip(&[("xl/workbook.xml", book), ("xl/_rels/workbook.xml.rels", &rels), ("xl/s.xml", &sheet), ("xl/st.xml", &styles)])), "xl/workbook.xml", "XLSX", flow).unwrap()
    }

    #[test]
    fn sheets_formats_and_formulas() {
        let styles = "<numFmts><numFmt numFmtId='164' formatCode='0.0&quot; kg&quot;'/></numFmts><fonts><font><sz val='11'/><name val='Calibri'/></font></fonts><cellXfs><xf/><xf numFmtId='164'/><xf numFmtId='14'/></cellXfs>";
        let d = xlsx(
            "<sheetData><row r='1'><c r='A1' t='inlineStr'><is><t>Apples</t></is></c><c r='B1' s='1'><v>2.25</v></c></row><row r='2'><c r='A2' s='2'><v>45000</v></c><c r='B2' s='1'><f>B1*4</f></c><c r='C2'><f t='shared' si='0' ref='C2:C3'>B2+1</f></c></row><row r='3'><c r='B3'><v>5</v></c><c r='C3'><f t='shared' si='0'/></c></row></sheetData>",
            styles,
        );
        let t = d.page_text(0);
        assert_eq!(d.page_count(), 1);
        assert!(["Apples", "2.3 kg", "3/15/2023", "9.0 kg", "10", "6"].iter().all(|s| t.contains(s)), "{t}");
    }

    #[test]
    fn sheets_are_cut_into_pages() {
        let rows: String = (1..=100).map(|r| format!("<row r='{r}'><c r='A{r}'><v>{r}</v></c><c r='Z{r}'><v>{}</v></c></row>", r + 1000)).collect();
        let d = xlsx(&format!("<sheetData>{rows}</sheetData>"), "");
        // Two pages down, three across of which the middle one is empty.
        assert_eq!(d.page_count(), 4);
        assert!(d.page_text(0).starts_with("1\n2\n") && d.page_text(2).starts_with("1001\n"));
        let fit = format!("<sheetPr><pageSetUpPr fitToPage='1'/></sheetPr><sheetData>{rows}</sheetData><pageSetup paperSize='9' orientation='landscape' fitToHeight='0'/><headerFooter><oddHeader>&amp;LPage &amp;P of &amp;N</oddHeader></headerFooter>");
        let d = xlsx(&fit, "");
        assert!(d.page_count() == 2 && d.page_size(0).0 > d.page_size(0).1);
        assert!(d.page_text(1).contains(&format!("Page 2 of {}", d.page_count())), "{}", d.page_text(1));
    }

    #[test]
    fn damaged_documents_do_not_panic() {
        assert_eq!((drawing::hex("\u{FFFD}12345"), drawing::hex("80FF0001")), (None, Some([255, 0, 1])));
        let body = format!("<w:p><w:pPr><w:ind w:left='-99999999'/><w:spacing w:line='1' w:lineRule='exact'/></w:pPr><w:r><w:rPr><w:sz w:val='0'/></w:rPr><w:t>a b c d</w:t><w:tab/><w:t>x</w:t></w:r></w:p><w:tbl><w:tr/><w:tr><w:tc><w:tcPr><w:gridSpan w:val='9'/><w:vMerge/></w:tcPr></w:tc></w:tr></w:tbl>{PAGE}");
        for n in (0..body.len()).step_by(7).chain([body.len()]) {
            let d = docx(&body[..n], &[]);
            assert!(!d.pages.is_empty() && d.pages.len() < 50);
        }
        let sheet = "<cols><col min='0' max='99999' width='-5'/></cols><sheetFormatPr defaultRowHeight='0'/><sheetData><row r='0'><c r='A0'><v>1</v></c></row><row r='999999999'><c r='ZZZZZ1' s='77'><f>A1:</f></c></row></sheetData><mergeCells><mergeCell ref='C9:A1'/></mergeCells><pageSetup scale='99999' paperSize='-1'/>";
        for n in (0..sheet.len()).step_by(5).chain([sheet.len()]) {
            let d = xlsx(&sheet[..n], "<cellXfs><xf fontId='9' fillId='-1'/></cellXfs>");
            (0..d.page_count().min(3)).for_each(|i| drop(d.page_text(i)));
        }
    }
}

/// The program of an installed font family, when there is one.
pub fn program(family: &str, bold: bool, italic: bool) -> Option<std::sync::Arc<crate::render::font::FontProgram>> {
    fonts::installed_program(family, bold, italic)
}
