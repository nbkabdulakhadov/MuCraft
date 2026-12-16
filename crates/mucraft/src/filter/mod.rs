//! Stream decoding filters (ISO 32000-1 §7.4) and the zlib encoder.
//!
//! Decoders are tolerant: PDF streams are often truncated or corrupt, so they
//! return everything decoded up to the problem plus `Some(error)`.

pub mod ascii;
pub mod brotli;
pub mod checksum;
pub mod deflate;
pub mod inflate;
pub mod lzw;
pub mod optimal;
pub mod predictor;
pub mod runlength;

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub struct FilterError(pub String);

impl fmt::Display for FilterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FilterError {}

pub use ascii::{ascii85_decode, ascii_hex_decode};
pub use lzw::lzw_decode;
pub use predictor::apply_predictor;
pub use runlength::run_length_decode;

/// FlateDecode: zlib stream, also accepting raw deflate data with a missing
/// or bogus zlib header. Bad Adler-32 checksums are ignored.
pub fn flate_decode(input: &[u8], size_hint: usize) -> (Vec<u8>, Option<FilterError>) {
    inflate::zlib_decode(input, size_hint)
}

/// zlib-format compression, `level` 0..=9.
pub fn flate_encode(input: &[u8], level: u8) -> Vec<u8> {
    deflate::zlib_encode(input, level)
}
