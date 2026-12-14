use mucraft::pdf::object::Object;
fn main() {
    let doc = mucraft::Document::open(std::env::args().nth(1).unwrap()).unwrap();
    let page = doc.page(0).unwrap();
    let res = page.resources().unwrap();
    let xo = doc.dict_get(&res, b"XObject");
    for (k, v) in xo.as_dict().unwrap().iter() {
        let o = doc.resolve(v);
        let s = o.as_stream().unwrap();
        let r = mucraft::pdf::stream::decode(&doc, s, true);
        println!("{:?}: decode -> {:?}", k, r.as_ref().map(|(d, c)| (d.len(), c.is_some())));
        let img = mucraft::render::image::Image::load(&doc, s, Some(&res), (0.0, 0.0));
        println!("image: {:?} {:?}", img, img.as_ref().map(|i| i.data[..30].to_vec()));
        let _ = Object::Null;
    }
}
