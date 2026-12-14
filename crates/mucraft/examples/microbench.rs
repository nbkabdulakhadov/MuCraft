use mucraft::raster::pixmap::Pixmap;
use mucraft::IRect;
use std::time::Instant;
fn main() {
    let r = IRect::new(0, 0, 2550, 3300);
    let t = Instant::now();
    for _ in 0..20 { let mut p = Pixmap::new(r, 3, false); p.clear(255); std::hint::black_box(&p); }
    println!("new+clear: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0 / 20.0);
    let t = Instant::now();
    for _ in 0..20 { let p = vec![255u8; 2550 * 3300 * 3]; std::hint::black_box(&p); }
    println!("vec![255]: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0 / 20.0);
    let doc = mucraft::Document::open(std::env::args().nth(1).unwrap()).unwrap();
    let n = doc.page_count();
    let opts = mucraft::RenderOptions { zoom: 300.0 / 72.0, ..Default::default() };
    for _ in 0..2 {
        let t = Instant::now();
        for i in 0..n { let p = doc.page(i).unwrap(); std::hint::black_box(mucraft::render::render_page(&p, &opts).unwrap()); }
        println!("render 300dpi: {:.2} ms/page", t.elapsed().as_secs_f64() * 1000.0 / n as f64);
    }
    // interpretation with a null text device
    let t = Instant::now();
    for i in 0..n { let p = doc.page(i).unwrap(); std::hint::black_box(mucraft::text::extract_chars(&p)); }
    println!("interp+text: {:.2} ms/page", t.elapsed().as_secs_f64() * 1000.0 / n as f64);
}
