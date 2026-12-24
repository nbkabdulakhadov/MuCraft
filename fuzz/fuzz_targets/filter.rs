#![no_main]
mod common;
use mucraft::filter::{self, ascii, brotli, inflate, lzw, optimal, predictor, runlength};

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    common::keep(data);
    let Some((what, data)) = common::split(data) else { return };
    match what % 10 {
        0 => drop(inflate::zlib_decode(data, 0)),
        1 => drop(inflate::inflate_raw(data, 100)),
        2 => drop(brotli::decode(data, 0)),
        3 => drop(lzw::lzw_decode(data, data.len() % 2 == 0)),
        4 => drop(ascii::ascii85_decode(data)),
        5 => drop(ascii::ascii_hex_decode(data)),
        6 => drop(runlength::run_length_decode(data)),
        7 => {
            if let [p, c, b, n, rest @ ..] = data {
                let _ = predictor::apply_predictor(rest, *p as i32, *c as usize, *b as usize, *n as usize * 7);
            }
        }
        8 => {
            let level = data.first().map_or(0, |b| b % 10);
            let (back, e) = filter::flate_decode(&filter::flate_encode(data, level), data.len());
            assert!(e.is_none() && back == data);
        }
        _ => {
            let (back, e) = filter::flate_decode(&optimal::zlib_smallest(data), data.len());
            assert!(e.is_none() && back == data);
        }
    }
});
