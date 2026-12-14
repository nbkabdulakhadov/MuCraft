fn main() {
    let d = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    match mucraft::codec::jbig2::decode_embedded(&d, None) {
        Ok(b) => println!("ok {}x{} stride {} first bytes {:?}", b.width, b.height, b.stride, &b.data[..8]),
        Err(e) => println!("error {e}"),
    }
}
