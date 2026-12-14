fn main() {
    let p = std::env::args().nth(1).unwrap();
    let d = std::fs::read(&p).unwrap();
    let img = mucraft::codec::jpx::decode(&d, &Default::default()).unwrap();
    println!("{:?}", &img.data[..img.data.len().min(26)]);
}
