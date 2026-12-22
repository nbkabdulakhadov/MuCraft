//! Hangul Word Processor documents: packages of OWPML parts (`.hwpx`), and
//! binary files of versions 3 and 5, whose records are written as such
//! parts first.

mod five;
mod owpml;
mod three;

pub use five::read as read_hwp;
pub use three::{is_hwp3, read as read_hwp3};

use super::dom::Dom;
use super::package::Package;
use crate::error::{Error, Result};
use crate::formats::zip::Zip;
use std::collections::HashMap;

/// Whether a zip archive is a Hangul document.
pub fn is_hwpx(z: &Zip) -> bool {
    z.find("Contents/header.xml").is_some() || z.find("mimetype").and_then(|e| z.read(e)).is_some_and(|m| m.starts_with(b"application/hwp+zip"))
}

pub fn read_hwpx(z: &Zip) -> Result<Package> {
    let part = |n: &str| z.find(n).and_then(|e| z.read(e));
    let head = Dom::parse(part("Contents/header.xml").ok_or_else(|| Error::Syntax("Hangul document without a header".into()))?);
    // The list of files says where things are; without it they have their
    // usual names.
    let list = Dom::parse(part("Contents/content.hpf").unwrap_or_default());
    let mut files: HashMap<String, String> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for e in list.root().find("manifest").into_iter().flat_map(|m| m.elements()) {
        if let (Some(id), Some(h)) = (e.attr("id"), e.attr_text("href")) {
            files.insert(id.to_string(), h.to_string());
        }
    }
    for e in list.root().find("spine").into_iter().flat_map(|m| m.elements()) {
        if let Some(h) = e.attr("idref").and_then(|i| files.get(i)).filter(|h| h.contains("section")) {
            order.push(h.clone());
        }
    }
    if order.is_empty() {
        order = (0..1000).map(|i| format!("Contents/section{i}.xml")).take_while(|n| z.find(n).is_some()).collect();
    }
    let sections: Vec<Dom> = order.iter().filter_map(|n| part(n)).map(Dom::parse).collect();
    if sections.is_empty() {
        return Err(Error::Syntax("Hangul document without text".into()));
    }
    let masters: HashMap<String, Dom> = z.entries.iter().filter(|e| e.name.starts_with("Contents/masterpage")).filter_map(|e| Some((e.name.strip_prefix("Contents/")?.strip_suffix(".xml")?.to_string(), Dom::parse(z.read(e)?)))).collect();
    let file = |id: &str| {
        if let Some(d) = files.get(id).and_then(|h| part(h)) {
            return Some(d);
        }
        if let Some(d) = part(id) {
            return Some(d);
        }
        let at = format!("BinData/{id}.");
        z.entries.iter().find(|e| e.name.starts_with(&at)).and_then(|e| z.read(e))
    };
    let meta = |n: &str| list.root().find("metadata").into_iter().flat_map(|m| m.elements()).find(|e| e.name() == n || e.attr("name") == Some(n)).map(|e| e.text()).unwrap_or_default();
    Ok(owpml::read(&owpml::Parts { head: &head, sections: &sections, masters: &masters, file: &file, title: meta("title"), author: meta("creator") }))
}

#[cfg(test)]
mod tests {
    use crate::AnyDocument;

    #[test]
    fn packages() {
        let head = "<hh:head><hh:refList>\
            <hh:fontfaces><hh:fontface lang='HANGUL'><hh:font id='0' face='바탕'/></hh:fontface></hh:fontfaces>\
            <hh:borderFills><hh:borderFill id='1'><hh:leftBorder type='SOLID' width='0.12 mm' color='#000000'/></hh:borderFill></hh:borderFills>\
            <hh:charProperties><hh:charPr id='0' height='1000' textColor='#000000'/></hh:charProperties>\
            <hh:numberings><hh:numbering id='1'><hh:paraHead start='1' level='1' numFormat='HANGUL_SYLLABLE'>^1)</hh:paraHead></hh:numbering></hh:numberings>\
            <hh:paraProperties><hh:paraPr id='0'><hh:heading type='NUMBER' idRef='1' level='0'/></hh:paraPr><hh:paraPr id='1'/></hh:paraProperties>\
            </hh:refList></hh:head>";
        let cell = |x: u32, y: u32, rows: u32, t: &str| format!("<hp:tc borderFillIDRef='1'><hp:subList><hp:p paraPrIDRef='1'><hp:run charPrIDRef='0'><hp:t>{t}</hp:t></hp:run></hp:p></hp:subList><hp:cellAddr colAddr='{x}' rowAddr='{y}'/><hp:cellSpan colSpan='1' rowSpan='{rows}'/><hp:cellSz width='7200' height='2000'/></hp:tc>");
        let table = format!("<hp:tbl><hp:sz width='14400' height='4000'/><hp:pos treatAsChar='1'/><hp:tr>{}{}</hp:tr><hp:tr>{}</hp:tr></hp:tbl>", cell(0, 0, 2, "tall"), cell(1, 0, 1, "up"), cell(1, 1, 1, "down"));
        let text = format!(
            "<hs:sec><hp:p paraPrIDRef='0'><hp:run charPrIDRef='0'><hp:secPr><hp:pagePr landscape='WIDELY' width='59528' height='84188'><hp:margin left='7200' right='7200' top='7200' bottom='7200' header='0' footer='0'/></hp:pagePr></hp:secPr><hp:t>첫째</hp:t></hp:run></hp:p>\
            <hp:p paraPrIDRef='0' pageBreak='1'><hp:run charPrIDRef='0'><hp:t>둘<hp:nbSpace/>째</hp:t></hp:run></hp:p><hp:p paraPrIDRef='1'><hp:run charPrIDRef='0'>{table}</hp:run></hp:p></hs:sec>"
        );
        let z = super::super::tests::zip(&[("mimetype", "application/hwp+zip"), ("META-INF/container.xml", "<container/>"), ("Contents/header.xml", head), ("Contents/section0.xml", &text)]);
        let d = super::super::open_hwpx(z, &Default::default()).unwrap();
        assert_eq!(d.page_count(), 2);
        let (a, b) = (d.page_text(0), d.page_text(1));
        assert!(a.contains("가)") && a.contains("첫째"), "{a}");
        assert!(b.contains("나)") && b.contains("둘\u{A0}째") && ["tall", "up", "down"].iter().all(|t| b.contains(t)), "{b}");
    }

    #[test]
    fn version_3() {
        let mut d = b"HWP Document File V3.00 \x1A\x01\x02\x03\x04\x05".to_vec();
        let mut info = [0u8; 128];
        // A page of 8 by 10 inches with margins of one.
        for (at, v) in [(6, 18_000u16), (8, 14_400), (10, 1800), (12, 1800), (14, 1800), (16, 1800)] {
            info[at..at + 2].copy_from_slice(&v.to_le_bytes());
        }
        d.extend(info);
        d.resize(d.len() + 1008, 0);
        // No fonts and no styles.
        d.extend([0; 16]);
        let letters = || {
            let mut c = vec![0u8; 31];
            c[..2].copy_from_slice(&250u16.to_le_bytes());
            c[9..16].fill(100);
            c
        };
        let para = |text: &[u16]| {
            let mut p = vec![0u8];
            p.extend((text.len() as u16).to_le_bytes());
            p.extend([0; 9]);
            p.extend(letters());
            if !text.is_empty() {
                let mut s = vec![0u8; 187];
                s[6] = 160;
                p.extend(s);
                p.extend(text.iter().flat_map(|c| c.to_le_bytes()));
            }
            p
        };
        // A tab takes the place of four characters.
        d.extend(para(&[0xD065, 0x8B69, 9, 0, 0, 9, b'a' as u16, 13]));
        d.extend(para(&[]));
        let d = AnyDocument::from_bytes(d, "hwp").unwrap();
        assert_eq!((d.page_count(), d.page_size(0)), (1, (576.0, 720.0)));
        let t = d.text(0);
        assert!(t.contains("한글") && t.contains('a'), "{t}");
    }
}
