//! The engine that runs the scripts of web pages.
#![no_main]
mod common;
use mucraft::ecma::Interp;
use std::time::{Duration, Instant};

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    common::keep(data);
    if let Ok(s) = std::str::from_utf8(data) {
        let mut it = Interp::new();
        it.until = Some(Instant::now() + Duration::from_millis(500));
        it.most = 2 << 30;
        let _ = it.eval(s, "");
        it.run_jobs();
    }
});
