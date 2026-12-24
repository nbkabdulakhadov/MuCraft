#![no_main]
mod common;
use mucraft::pdf::{lexer::Lexer, parser};

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    common::keep(data);
    let mut l = Lexer::new(data);
    while !l.eof() {
        l.next_token();
    }
    let mut l = Lexer::new(data);
    for _ in 0..1000 {
        if l.eof() || parser::parse_object(&mut l).is_err() {
            break;
        }
    }
});
