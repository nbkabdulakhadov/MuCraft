//! Decodes JPEG and JPEG 2000 files 25 times and reports the best time.
use std::time::Instant;
fn main() {
    for path in std::env::args().skip(1) {
        let data = std::fs::read(&path).unwrap();
        let mut best = f64::MAX;
        let mut px = 0usize;
        for _ in 0..25 {
            let t = Instant::now();
            if data.starts_with(&[0xFF, 0xD8]) {
                let img = mucraft::codec::jpeg::decode(&data, &mucraft::codec::jpeg::DecodeOptions::default()).unwrap();
                px = img.width as usize * img.height as usize;
                std::hint::black_box(img);
            } else {
                let img = mucraft::codec::jpx::decode(&data, &mucraft::codec::jpx::JpxOptions::default()).unwrap();
                px = img.width as usize * img.height as usize;
                std::hint::black_box(img);
            }
            best = best.min(t.elapsed().as_secs_f64());
        }
        println!("{path}: {:.1} ms ({:.0} Mpx/s)", best * 1000.0, px as f64 / best / 1e6);
    }
}
