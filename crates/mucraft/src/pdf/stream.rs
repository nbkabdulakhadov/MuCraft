//! Stream filter pipeline (ISO 32000-1 §7.4).

use super::document::Document;
use super::object::{Dict, Object, Stream};
use crate::codec::{ccitt, jbig2, jpeg, jpx};
use crate::error::{Error, Result};
use crate::filter;

/// Image codec left undecoded when the caller wants to handle it itself
/// (e.g. reduced-resolution JPEG decoding).
#[derive(Debug, Clone)]
pub enum ImageCodec {
    Dct { color_transform: Option<bool> },
    Jpx,
    Jbig2 { globals: Option<Vec<u8>> },
    Ccitt(ccitt::CcittParams),
}

fn canonical(name: &[u8]) -> &[u8] {
    match name {
        b"Fl" => b"FlateDecode",
        b"Br" => b"BrotliDecode",
        b"LZW" => b"LZWDecode",
        b"AHx" => b"ASCIIHexDecode",
        b"A85" => b"ASCII85Decode",
        b"RL" => b"RunLengthDecode",
        b"CCF" => b"CCITTFaxDecode",
        b"DCT" => b"DCTDecode",
        n => n,
    }
}

fn is_image_filter(name: &[u8]) -> bool {
    matches!(canonical(name), b"DCTDecode" | b"JPXDecode" | b"JBIG2Decode" | b"CCITTFaxDecode")
}

/// Lists (filter name, params) pairs, resolving references with `res`.
fn filter_list(d: &Dict, res: &dyn Fn(&Object) -> Object) -> Vec<(Vec<u8>, Option<Dict>)> {
    let f = d.get_any(&[b"Filter", b"F"]).map(res).unwrap_or(Object::Null);
    let p = d.get_any(&[b"DecodeParms", b"DP"]).map(res).unwrap_or(Object::Null);
    let names: Vec<Vec<u8>> = match &f {
        Object::Name(n) => vec![n.as_bytes().to_vec()],
        Object::Array(a) => a.iter().filter_map(|x| res(x).as_name().map(|n| n.to_vec())).collect(),
        _ => vec![],
    };
    // Numbers of the parameters may be objects, too.
    let own = |d: &Dict| {
        let mut own = d.clone();
        for (k, v) in d.iter().filter(|(_, v)| matches!(v, Object::Ref(_))) {
            let v = res(v);
            if matches!(v, Object::Int(_) | Object::Real(_) | Object::Bool(_)) {
                own.set(k.as_bytes(), v);
            }
        }
        own
    };
    let params: Vec<Option<Dict>> = match &p {
        Object::Dict(d) => vec![Some(own(d))],
        Object::Array(a) => a.iter().map(|x| res(x).as_dict().map(own)).collect(),
        _ => vec![],
    };
    names.into_iter().enumerate().map(|(i, n)| (n, params.get(i).cloned().flatten())).collect()
}

fn pint(p: &Option<Dict>, k: &[u8], def: i64) -> i64 {
    p.as_ref().and_then(|d| d.get_int(k)).unwrap_or(def)
}

fn pbool(p: &Option<Dict>, k: &[u8], def: bool) -> bool {
    p.as_ref().and_then(|d| d.get_bool(k)).unwrap_or(def)
}

/// The predictor, colours, bits to a colour and columns.
fn predictor(p: &Option<Dict>) -> (i32, usize, usize, usize) {
    (
        pint(p, b"Predictor", 1) as i32,
        pint(p, b"Colors", 1).clamp(1, 32) as usize,
        pint(p, b"BitsPerComponent", 8).clamp(1, 16) as usize,
        pint(p, b"Columns", 1).clamp(1, 1 << 24) as usize,
    )
}

fn predict(data: Vec<u8>, p: &Option<Dict>) -> Vec<u8> {
    let (pred, colors, bpc, cols) = predictor(p);
    if pred <= 1 {
        return data;
    }
    match filter::apply_predictor(&data, pred, colors, bpc, cols) {
        Ok(v) => v,
        Err(_) => data,
    }
}

pub fn ccitt_params(p: &Option<Dict>) -> ccitt::CcittParams {
    ccitt::CcittParams {
        k: pint(p, b"K", 0) as i32,
        end_of_line: pbool(p, b"EndOfLine", false),
        encoded_byte_align: pbool(p, b"EncodedByteAlign", false),
        columns: pint(p, b"Columns", 1728).clamp(1, 1 << 20) as u32,
        rows: pint(p, b"Rows", 0).clamp(0, 1 << 24) as u32,
        end_of_block: pbool(p, b"EndOfBlock", true),
        black_is_1: pbool(p, b"BlackIs1", false),
        damaged_rows_before_error: pint(p, b"DamagedRowsBeforeError", 0).max(0) as u32,
    }
}

fn apply_one(
    name: &[u8],
    params: &Option<Dict>,
    data: Vec<u8>,
    jbig2_globals: &dyn Fn(&Option<Dict>) -> Option<Vec<u8>>,
) -> Result<Vec<u8>> {
    let hint = data.len() * 4;
    Ok(match canonical(name) {
        b"FlateDecode" => {
            let (out, _err) = filter::flate_decode(&data, hint);
            predict(out, params)
        }
        b"BrotliDecode" => predict(filter::brotli::decode(&data, hint).0, params),
        b"LZWDecode" => {
            let (out, _err) = filter::lzw_decode(&data, pint(params, b"EarlyChange", 1) != 0);
            predict(out, params)
        }
        b"ASCIIHexDecode" => filter::ascii_hex_decode(&data).0,
        b"ASCII85Decode" => filter::ascii85_decode(&data).0,
        b"RunLengthDecode" => filter::run_length_decode(&data).0,
        b"Crypt" => data,
        b"CCITTFaxDecode" => ccitt::decode(&data, &ccitt_params(params)).0,
        b"DCTDecode" => {
            let ct = params.as_ref().and_then(|d| d.get_int(b"ColorTransform")).map(|v| v != 0);
            let img = jpeg::decode(&data, &jpeg::DecodeOptions { color_transform: ct, scale_denom: 1, height: None })
                .map_err(|e| Error::Other(format!("DCTDecode: {}", e.0)))?;
            img.data
        }
        b"JPXDecode" => {
            let img = jpx::decode(&data, &jpx::JpxOptions::default()).map_err(|e| Error::Other(format!("JPXDecode: {}", e.0)))?;
            img.data
        }
        b"JBIG2Decode" => {
            let g = jbig2_globals(params);
            let bm = jbig2::decode_embedded(&data, g.as_deref()).map_err(|e| Error::Other(format!("JBIG2Decode: {}", e.0)))?;
            // PDF expects 0 = black for DeviceGray; JBIG2 uses 1 = black.
            let mut v = bm.data;
            for b in v.iter_mut() {
                *b = !*b;
            }
            v
        }
        other => return Err(Error::Unsupported(format!("filter {}", String::from_utf8_lossy(other)))),
    })
}

/// Decodes the stream's data. With `stop_at_image`, a trailing image codec
/// is not applied but returned instead.
pub fn decode(doc: &Document, s: &Stream, stop_at_image: bool) -> Result<(Vec<u8>, Option<ImageCodec>)> {
    let res = |o: &Object| doc.resolve(o);
    let filters = filter_list(&s.dict, &res);
    let mut data = doc.stream_raw_decrypted(s);
    let globals = |p: &Option<Dict>| -> Option<Vec<u8>> {
        thread_local! {
            /// The globals are being read: those of globals are not, which
            /// might be themselves.
            static WITHIN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        let g = p.as_ref()?.get(b"JBIG2Globals")?;
        if WITHIN.replace(true) {
            return None;
        }
        let data = doc.stream_data(g);
        WITHIN.set(false);
        data
    };
    let n = filters.len();
    for (i, (name, params)) in filters.iter().enumerate() {
        if stop_at_image && i == n - 1 && is_image_filter(name) {
            let codec = match canonical(name) {
                b"DCTDecode" => ImageCodec::Dct {
                    color_transform: params.as_ref().and_then(|d| d.get_int(b"ColorTransform")).map(|v| v != 0),
                },
                b"JPXDecode" => ImageCodec::Jpx,
                b"JBIG2Decode" => ImageCodec::Jbig2 { globals: globals(params) },
                _ => ImageCodec::Ccitt(ccitt_params(params)),
            };
            return Ok((data, Some(codec)));
        }
        data = match apply_one(name, params, data, &globals) {
            Ok(d) => d,
            Err(e) => {
                doc.warn(match s.id {
                    Some(r) => format!("object {}: {e}", r.num),
                    None => e.to_string(),
                });
                return Err(e);
            }
        };
    }
    Ok((data, None))
}

/// Decodes the stream's data and gives it to `take` in pieces of `piece`
/// bytes, of which the last may be shorter, without holding all of it where
/// it is Flate; it ends where `take` says false. Gives false, and nothing to
/// `take`, for data of an image codec.
pub fn decode_pieces(doc: &Document, s: &Stream, piece: usize, take: &mut dyn FnMut(Vec<u8>) -> bool) -> Result<bool> {
    let mut filters = filter_list(&s.dict, &|o| doc.resolve(o));
    if filters.last().is_some_and(|f| is_image_filter(&f.0)) {
        return Ok(false);
    }
    let flate = filters.pop_if(|f| canonical(&f.0) == b"FlateDecode");
    let mut data = doc.stream_raw_decrypted(s);
    for (name, params) in &filters {
        data = apply_one(name, params, data, &|_| None)?;
    }
    let mut out = Vec::new();
    let mut give = |out: &mut Vec<u8>| {
        while out.len() >= piece {
            let mut rest = Vec::with_capacity(piece + (1 << 20));
            rest.extend_from_slice(&out[piece..]);
            out.truncate(piece);
            if !take(std::mem::replace(out, rest)) {
                return false;
            }
        }
        true
    };
    match flate {
        Some((_, params)) => {
            let (pred, colors, bpc, cols) = predictor(&params);
            let mut rows = filter::predictor::Rows::new(pred, colors, bpc, cols);
            let mut going = true;
            filter::inflate::zlib_pieces(&data, &mut |d| {
                match &mut rows {
                    Some(r) => r.push(d, &mut out),
                    None => out.extend_from_slice(d),
                }
                going = give(&mut out);
                going
            });
            if !going {
                return Ok(true);
            }
            if let Some(r) = &mut rows {
                r.end(&mut out);
            }
        }
        None => {
            for d in data.chunks(piece) {
                out.extend_from_slice(d);
                if !give(&mut out) {
                    return Ok(true);
                }
            }
        }
    }
    if give(&mut out) && !out.is_empty() {
        take(out);
    }
    Ok(true)
}

/// Decodes a stream whose filter parameters are all direct and which is not
/// encrypted (used for xref streams before the document exists).
pub fn decode_direct(s: &Stream) -> Result<Vec<u8>> {
    let res = |o: &Object| o.clone();
    let filters = filter_list(&s.dict, &res);
    let mut data = s.raw.as_slice().to_vec();
    for (name, params) in &filters {
        data = apply_one(name, params, data, &|_| None)?;
    }
    Ok(data)
}

/// Decodes inline-image / content data given a filter dict (inline images).
pub fn decode_with_dict(doc: &Document, d: &Dict, raw: Vec<u8>, stop_at_image: bool) -> Result<(Vec<u8>, Option<ImageCodec>)> {
    let res = |o: &Object| doc.resolve(o);
    let filters = filter_list(d, &res);
    let mut data = raw;
    let n = filters.len();
    let globals = |p: &Option<Dict>| -> Option<Vec<u8>> { doc.stream_data(p.as_ref()?.get(b"JBIG2Globals")?) };
    for (i, (name, params)) in filters.iter().enumerate() {
        if stop_at_image && i == n - 1 && is_image_filter(name) {
            let codec = match canonical(name) {
                b"DCTDecode" => ImageCodec::Dct {
                    color_transform: params.as_ref().and_then(|d| d.get_int(b"ColorTransform")).map(|v| v != 0),
                },
                b"JPXDecode" => ImageCodec::Jpx,
                b"JBIG2Decode" => ImageCodec::Jbig2 { globals: globals(params) },
                _ => ImageCodec::Ccitt(ccitt_params(params)),
            };
            return Ok((data, Some(codec)));
        }
        data = apply_one(name, params, data, &globals)?;
    }
    Ok((data, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::object::ObjRef;

    #[test]
    fn globals_that_are_their_own() {
        let body = "%PDF-1.4\n1 0 obj\n<</Type/Catalog/Pages 2 0 R>>\nendobj\n2 0 obj\n<</Type/Pages/Kids[]/Count 0>>\nendobj\n5 0 obj\n<</Filter/JBIG2Decode/DecodeParms<</JBIG2Globals 5 0 R>>/Length 4>>\nstream\nabcd\nendstream\nendobj\ntrailer\n<</Root 1 0 R>>\n";
        let d = Document::from_bytes(body.as_bytes().to_vec()).unwrap();
        // It ends, whatever it says.
        let _ = d.stream_data(&Object::Ref(ObjRef { num: 5, gen: 0 }));
    }

    #[test]
    fn parameters_that_are_objects() {
        let mut p = Dict::default();
        p.set(b"Columns", Object::Ref(ObjRef { num: 7, gen: 0 }));
        p.set(b"JBIG2Globals", Object::Ref(ObjRef { num: 8, gen: 0 }));
        let mut d = Dict::default();
        d.set(b"Filter", Object::Name(crate::pdf::object::Name::new(b"CCITTFaxDecode")));
        d.set(b"DecodeParms", Object::from(p));
        let list = filter_list(&d, &|o| match o {
            Object::Ref(r) if r.num == 7 => Object::Int(4416),
            Object::Ref(_) => Object::Null,
            o => o.clone(),
        });
        let p = list[0].1.as_ref().unwrap();
        assert_eq!(p.get_int(b"Columns"), Some(4416));
        // What is not a number stays a reference.
        assert!(matches!(p.get(b"JBIG2Globals"), Some(Object::Ref(_))));
    }
}
