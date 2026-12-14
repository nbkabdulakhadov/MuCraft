use mucraft::codec::jpx::mq::Cx;
    struct Enc {
    a: u32,
    c: u32,
    ct: i32,
    b: i32,
    out: Vec<u8>,
}
impl Enc {
    fn new() -> Self {
        Enc { a: 0x8000, c: 0, ct: 12, b: -1, out: Vec::new() }
    }
    fn byteout(&mut self) {
        if self.b == 0xFF {
            self.out.push(0xFF);
            self.b = (self.c >> 20) as i32;
            self.c &= 0xFFFFF;
            self.ct = 7;
        } else if self.c < 0x8000000 {
            if self.b >= 0 {
                self.out.push(self.b as u8);
            }
            self.b = (self.c >> 19) as i32;
            self.c &= 0x7FFFF;
            self.ct = 8;
        } else {
            self.b += 1;
            if self.b == 0xFF {
                self.c &= 0x7FFFFFF;
                self.out.push(0xFF);
                self.b = (self.c >> 20) as i32;
                self.c &= 0xFFFFF;
                self.ct = 7;
            } else {
                if self.b >= 0 {
                    self.out.push(self.b as u8);
                }
                self.b = (self.c >> 19) as i32;
                self.c &= 0x7FFFF;
                self.ct = 8;
            }
        }
    }
    fn renorm(&mut self) {
        loop {
            self.a <<= 1;
            self.c <<= 1;
            self.ct -= 1;
            if self.ct == 0 {
                self.byteout();
            }
            if self.a & 0x8000 != 0 {
                break;
            }
        }
    }
    fn encode(&mut self, cx: &mut Cx, d: u32) {
        use mucraft::codec::jpx::mq::QE;
        let (qe, nmps, nlps, sw) = QE[cx.idx as usize];
        let qe = qe as u32;
        if d == cx.mps as u32 {
            self.a -= qe;
            if self.a & 0x8000 == 0 {
                if self.a < qe {
                    self.a = qe;
                } else {
                    self.c += qe;
                }
                cx.idx = nmps;
                self.renorm();
            } else {
                self.c += qe;
            }
        } else {
            self.a -= qe;
            if self.a < qe {
                self.c += qe;
            } else {
                self.a = qe;
            }
            if sw == 1 {
                cx.mps ^= 1;
            }
            cx.idx = nlps;
            self.renorm();
        }
    }
    fn flush(mut self) -> Vec<u8> {
        let temp = self.c + self.a;
        self.c |= 0xFFFF;
        if self.c >= temp {
            self.c -= 0x8000;
        }
        self.c <<= self.ct;
        self.byteout();
        self.c <<= self.ct;
        self.byteout();
        if self.b >= 0 && self.b != 0xFF {
            self.out.push(self.b as u8);
        }
        self.out.push(0xFF);
        self.out.push(0xAC);
        self.out
    }
}


fn main() {
    let (w, h) = (200u32, 120u32);
    let px = |x: u32, y: u32| -> u32 { (((x / 10 + y / 10) % 2 == 0) as u32) ^ (((x as i32 - 100).pow(2) + (y as i32 - 60).pow(2) < 1600) as u32) };
    let get = |x: i32, y: i32| -> u32 { if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 { 0 } else { px(x as u32, y as u32) } };
    let mut e = Enc::new();
    let mut cx = vec![Cx::default(); 1 << 16];
    for y in 0..h as i32 { for x in 0..w as i32 {
        let g = |dx: i32, dy: i32| get(x + dx, y + dy);
        let ctx = (g(-2, -2) << 15) | (g(-1, -2) << 14) | (g(0, -2) << 13) | (g(1, -2) << 12) | (g(2, -2) << 11)
            | (g(-3, -1) << 10) | (g(-2, -1) << 9) | (g(-1, -1) << 8) | (g(0, -1) << 7) | (g(1, -1) << 6) | (g(2, -1) << 5)
            | (g(3, -1) << 4) | (g(-4, 0) << 3) | (g(-3, 0) << 2) | (g(-2, 0) << 1) | g(-1, 0);
        e.encode(&mut cx[ctx as usize], get(x, y));
    }}
    let data = e.flush();
    let mut s = Vec::new();
    // page info segment (number 0, type 48, page 1)
    let be = |v: u32| v.to_be_bytes();
    s.extend_from_slice(&be(0)); s.push(48); s.push(0); s.push(1); s.extend_from_slice(&be(19));
    s.extend_from_slice(&be(w)); s.extend_from_slice(&be(h)); s.extend_from_slice(&be(0)); s.extend_from_slice(&be(0)); s.push(0); s.extend_from_slice(&[0, 0]);
    // immediate generic region (number 1, type 38)
    let seglen = 17 + 1 + 8 + data.len() as u32;
    s.extend_from_slice(&be(1)); s.push(38); s.push(0); s.push(1); s.extend_from_slice(&be(seglen));
    s.extend_from_slice(&be(w)); s.extend_from_slice(&be(h)); s.extend_from_slice(&be(0)); s.extend_from_slice(&be(0)); s.push(0);
    s.push(0); // flags: arith, template 0, no TPGDON
    s.extend_from_slice(&[3, 0xFF, 0xFD, 0xFF, 2, 0xFE, 0xFE, 0xFE]);
    s.extend_from_slice(&data);
    // end of page
    s.extend_from_slice(&be(2)); s.push(49); s.push(0); s.push(1); s.extend_from_slice(&be(0));
    std::fs::write(std::env::args().nth(1).unwrap(), s).unwrap();
}
