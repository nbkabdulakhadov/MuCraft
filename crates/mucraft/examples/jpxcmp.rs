use mucraft::codec::jpx;
fn main() {
    for path in std::env::args().skip(1) {
        let data = std::fs::read(&path).unwrap();
        let reference = std::fs::read(format!("{path}.raw")).unwrap();
        let t = std::time::Instant::now();
        match jpx::decode(&data, &jpx::JpxOptions::default()) {
            Err(e) => println!("{path}: ERROR {e}"),
            Ok(img) => {
                let dt = t.elapsed();
                let mut inter = img.data.clone();
                if let Some(a) = &img.alpha {
                    let n = img.components as usize;
                    inter = img.data.chunks(n).zip(a.iter()).flat_map(|(p, &al)| { let mut v = p.to_vec(); v.push(al); v }).collect();
                }
                let (mut maxd, mut sum) = (0i32, 0f64);
                for (a, b) in inter.iter().zip(reference.iter()) { let d = (*a as i32 - *b as i32).abs(); maxd = maxd.max(d); sum += d as f64; }
                println!("{path}: {}x{}x{} lenok={} max={} mean={:.3} {:?}", img.width, img.height, img.components, inter.len() == reference.len(), maxd, sum / inter.len().max(1) as f64, dt);
            }
        }
    }
}
