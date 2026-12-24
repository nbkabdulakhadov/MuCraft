//! Pictures. The first byte says which decoder gets the rest.
#![no_main]
mod common;
use mucraft::codec::{bmp, ccitt, gif, jbig2, jpeg, jpx, jxr, png, raster, tiff, webp};

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    common::keep(data);
    let Some((what, data)) = common::split(data) else { return };
    common::setup();
    match what % 12 {
        0 => {
            let _ = jpeg::read_info(data);
            let _ = jpeg::decode(data, &jpeg::DecodeOptions { scale_denom: 1 << (what / 12 % 4), ..Default::default() });
        }
        1 => drop(jpx::decode(data, &jpx::JpxOptions { reduce: what / 12 % 3 })),
        2 => drop(jxr::decode(data)),
        3 => drop(jbig2::decode_file(data)),
        4 => drop(jbig2::decode_embedded(data, None)),
        5 => {
            if let [k, f, w, rest @ ..] = data {
                let p = ccitt::CcittParams { k: *k as i8 as i32, columns: *w as u32 * 9 + 1, end_of_line: f & 1 != 0, encoded_byte_align: f & 2 != 0, end_of_block: f & 4 != 0, black_is_1: f & 8 != 0, ..Default::default() };
                ccitt::decode(rest, &p);
            }
        }
        6 => drop(png::decode_png(data)),
        7 => {
            for i in tiff::pages(data).into_iter().take(3) {
                tiff::decode_page(data, i);
            }
        }
        8 => drop(gif::decode(data)),
        9 => drop(bmp::decode(data)),
        10 => drop(webp::decode(data, true)),
        _ => {
            let ext = ["", "tga", "pcx", "ras", "xbm", "xpm", "psd", "pcd", "pbm"][(what / 12) as usize % 9];
            raster::decode(data, ext);
        }
    }
});
