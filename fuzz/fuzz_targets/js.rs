#![no_main]
use mucraft::js::{Interp, Value};

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = Interp::new().eval(s, Value::Undef);
    }
});
