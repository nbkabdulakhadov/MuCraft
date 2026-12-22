//! Elliptic-curve arithmetic over the NIST prime curves P-256, P-384 and
//! P-521 (FIPS 186-4 / SEC 2) in Jacobian coordinates, and ECDSA signature
//! verification and creation (deterministic nonces, RFC 6979).

use super::bigint::BigUint;
use super::ct::{Fe, Field};
use super::hash::{hmac, HashAlg};
use std::sync::OnceLock;

pub struct Curve {
    pub name: &'static str,
    pub oid: &'static str,
    pub p: BigUint,
    pub a: BigUint,
    pub b: BigUint,
    pub g: (BigUint, BigUint),
    pub n: BigUint,
    /// Field element size in bytes.
    pub size: usize,
}

fn h(s: &str) -> BigUint {
    BigUint::from_hex(s)
}

fn make(name: &'static str, oid: &'static str, p: &str, b: &str, gx: &str, gy: &str, n: &str, size: usize) -> Curve {
    let p = h(p);
    let a = p.sub(&BigUint::from_u64(3));
    Curve { name, oid, a, b: h(b), g: (h(gx), h(gy)), n: h(n), size, p }
}

pub fn p256() -> &'static Curve {
    static C: OnceLock<Curve> = OnceLock::new();
    C.get_or_init(|| {
        make(
            "P-256",
            "1.2.840.10045.3.1.7",
            "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
            "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
            "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
            "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
            "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
            32,
        )
    })
}

pub fn p384() -> &'static Curve {
    static C: OnceLock<Curve> = OnceLock::new();
    C.get_or_init(|| {
        make(
            "P-384",
            "1.3.132.0.34",
            "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
            "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
            "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
            "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f",
            "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
            48,
        )
    })
}

pub fn p521() -> &'static Curve {
    static C: OnceLock<Curve> = OnceLock::new();
    C.get_or_init(|| {
        make(
            "P-521",
            "1.3.132.0.35",
            "01ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
            "0051953eb9618e1c9a1f929a21a0b68540eea2da725b99b315f3b8b489918ef109e156193951ec7e937b1652c0bd3bb1bf073573df883d2c34f1ef451fd46b503f00",
            "00c6858e06b70404e9cd9e3ecb662395b4429c648139053fb521f828af606b4d3dbaa14b5e77efe75928fe1dc127a2ffa8de3348b3c1856a429bf97e7e31c2e5bd66",
            "011839296a789a3bc0045c8a5fb42c7d1bd998f54449579b446817afbd17273e662c97ee72995ef42640c550b9013fad0761353c7086a272c24088be94769fd16650",
            "01fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffa51868783bf2f966b7fcc0148f709a5d03bb5c9b8899c47aebb6fb71e91386409",
            66,
        )
    })
}

/// The curve with a named-curve OID.
pub fn curve_by_oid(oid: &str) -> Option<&'static Curve> {
    match oid {
        "1.2.840.10045.3.1.7" => Some(p256()),
        "1.3.132.0.34" => Some(p384()),
        "1.3.132.0.35" => Some(p521()),
        _ => None,
    }
}

/// A point in Jacobian coordinates (Z = 0 is the point at infinity).
#[derive(Clone, Debug)]
struct Jac {
    x: BigUint,
    y: BigUint,
    z: BigUint,
}

impl Curve {
    fn mul(&self, a: &BigUint, b: &BigUint) -> BigUint {
        a.mod_mul(b, &self.p)
    }
    fn add(&self, a: &BigUint, b: &BigUint) -> BigUint {
        a.mod_add(b, &self.p)
    }
    fn sub(&self, a: &BigUint, b: &BigUint) -> BigUint {
        a.mod_sub(b, &self.p)
    }

    fn infinity() -> Jac {
        Jac { x: BigUint::from_u64(1), y: BigUint::from_u64(1), z: BigUint::zero() }
    }

    fn lift(&self, x: &BigUint, y: &BigUint) -> Jac {
        Jac { x: x.clone(), y: y.clone(), z: BigUint::from_u64(1) }
    }

    fn affine(&self, p: &Jac) -> Option<(BigUint, BigUint)> {
        if p.z.is_zero() {
            return None;
        }
        let zi = p.z.modinv_prime(&self.p);
        let zi2 = self.mul(&zi, &zi);
        let zi3 = self.mul(&zi2, &zi);
        Some((self.mul(&p.x, &zi2), self.mul(&p.y, &zi3)))
    }

    fn double(&self, p: &Jac) -> Jac {
        if p.z.is_zero() || p.y.is_zero() {
            return Self::infinity();
        }
        let xx = self.mul(&p.x, &p.x);
        let yy = self.mul(&p.y, &p.y);
        let yyyy = self.mul(&yy, &yy);
        let zz = self.mul(&p.z, &p.z);
        let t = self.add(&p.x, &yy);
        let s = self.sub(&self.sub(&self.mul(&t, &t), &xx), &yyyy);
        let s = self.add(&s, &s);
        let m = self.add(&self.add(&xx, &xx), &xx);
        let m = self.add(&m, &self.mul(&self.a, &self.mul(&zz, &zz)));
        let x3 = self.sub(&self.mul(&m, &m), &self.add(&s, &s));
        let y8 = self.add(&yyyy, &yyyy);
        let y8 = self.add(&y8, &y8);
        let y8 = self.add(&y8, &y8);
        let y3 = self.sub(&self.mul(&m, &self.sub(&s, &x3)), &y8);
        let yz = self.add(&p.y, &p.z);
        let z3 = self.sub(&self.sub(&self.mul(&yz, &yz), &yy), &zz);
        Jac { x: x3, y: y3, z: z3 }
    }

    fn add_points(&self, p: &Jac, q: &Jac) -> Jac {
        if p.z.is_zero() {
            return q.clone();
        }
        if q.z.is_zero() {
            return p.clone();
        }
        let z1z1 = self.mul(&p.z, &p.z);
        let z2z2 = self.mul(&q.z, &q.z);
        let u1 = self.mul(&p.x, &z2z2);
        let u2 = self.mul(&q.x, &z1z1);
        let s1 = self.mul(&self.mul(&p.y, &q.z), &z2z2);
        let s2 = self.mul(&self.mul(&q.y, &p.z), &z1z1);
        let hh = self.sub(&u2, &u1);
        let rr = self.sub(&s2, &s1);
        if hh.is_zero() {
            return if rr.is_zero() { self.double(p) } else { Self::infinity() };
        }
        let h2 = self.add(&hh, &hh);
        let i = self.mul(&h2, &h2);
        let j = self.mul(&hh, &i);
        let r = self.add(&rr, &rr);
        let v = self.mul(&u1, &i);
        let x3 = self.sub(&self.sub(&self.mul(&r, &r), &j), &self.add(&v, &v));
        let s1j = self.mul(&s1, &j);
        let y3 = self.sub(&self.mul(&r, &self.sub(&v, &x3)), &self.add(&s1j, &s1j));
        let zs = self.add(&p.z, &q.z);
        let z3 = self.mul(&self.sub(&self.sub(&self.mul(&zs, &zs), &z1z1), &z2z2), &hh);
        Jac { x: x3, y: y3, z: z3 }
    }

    /// k·P (double-and-add; variable time, for tests).
    #[cfg(test)]
    fn scalar_mul(&self, k: &BigUint, p: &Jac) -> Jac {
        let mut r = Self::infinity();
        for i in (0..k.bits()).rev() {
            r = self.double(&r);
            if k.bit(i) {
                r = self.add_points(&r, p);
            }
        }
        r
    }

    /// a·P + b·Q (Shamir's trick).
    fn double_mul(&self, a: &BigUint, p: &Jac, b: &BigUint, q: &Jac) -> Jac {
        let pq = self.add_points(p, q);
        let mut r = Self::infinity();
        for i in (0..a.bits().max(b.bits())).rev() {
            r = self.double(&r);
            match (a.bit(i), b.bit(i)) {
                (true, true) => r = self.add_points(&r, &pq),
                (true, false) => r = self.add_points(&r, p),
                (false, true) => r = self.add_points(&r, q),
                _ => {}
            }
        }
        r
    }

    pub fn on_curve(&self, x: &BigUint, y: &BigUint) -> bool {
        if *x >= self.p || *y >= self.p {
            return false;
        }
        let lhs = self.mul(y, y);
        let rhs = self.add(&self.add(&self.mul(&self.mul(x, x), x), &self.mul(&self.a, x)), &self.b);
        lhs == rhs
    }

    /// Decodes an SEC 1 point (uncompressed or compressed).
    pub fn decode_point(&self, d: &[u8]) -> Option<(BigUint, BigUint)> {
        let s = self.size;
        let (x, y) = match d.first()? {
            4 if d.len() == 1 + 2 * s => (BigUint::from_be(&d[1..1 + s]), BigUint::from_be(&d[1 + s..])),
            2 | 3 if d.len() == 1 + s => {
                // y = sqrt(x^3 + ax + b); all three primes are 3 mod 4.
                let x = BigUint::from_be(&d[1..]);
                let rhs = self.add(&self.add(&self.mul(&self.mul(&x, &x), &x), &self.mul(&self.a, &x)), &self.b);
                let e = self.p.add(&BigUint::from_u64(1)).shr(2);
                let mut y = rhs.modpow(&e, &self.p);
                if y.is_odd() != (d[0] == 3) {
                    y = self.p.sub(&y);
                }
                (x, y)
            }
            _ => return None,
        };
        self.on_curve(&x, &y).then_some((x, y))
    }

    pub fn encode_point(&self, x: &BigUint, y: &BigUint) -> Vec<u8> {
        let mut v = vec![4u8];
        v.extend(x.to_be(self.size));
        v.extend(y.to_be(self.size));
        v
    }

    /// The public point d·G (constant time in d).
    pub fn public_key(&self, d: &BigUint) -> Option<(BigUint, BigUint)> {
        self.mul_base_ct(d)
    }

    /// Complete projective addition for a = -3 (Renes, Costello, Batina
    /// 2016, algorithm 4): no exceptional cases, so doubling uses it too.
    fn add_complete(f: &Field, b: &[u32], p: &[Fe; 3], q: &[Fe; 3]) -> [Fe; 3] {
        let (x1, y1, z1) = (&p[0], &p[1], &p[2]);
        let (x2, y2, z2) = (&q[0], &q[1], &q[2]);
        let mut t0 = f.mul(x1, x2);
        let mut t1 = f.mul(y1, y2);
        let mut t2 = f.mul(z1, z2);
        let mut t3 = f.add(x1, y1);
        let mut t4 = f.add(x2, y2);
        t3 = f.mul(&t3, &t4);
        t4 = f.add(&t0, &t1);
        t3 = f.sub(&t3, &t4);
        t4 = f.add(y1, z1);
        let mut x3 = f.add(y2, z2);
        t4 = f.mul(&t4, &x3);
        x3 = f.add(&t1, &t2);
        t4 = f.sub(&t4, &x3);
        x3 = f.add(x1, z1);
        let mut y3 = f.add(x2, z2);
        x3 = f.mul(&x3, &y3);
        y3 = f.add(&t0, &t2);
        y3 = f.sub(&x3, &y3);
        let mut z3 = f.mul(b, &t2);
        x3 = f.sub(&y3, &z3);
        z3 = f.add(&x3, &x3);
        x3 = f.add(&x3, &z3);
        z3 = f.sub(&t1, &x3);
        x3 = f.add(&t1, &x3);
        y3 = f.mul(b, &y3);
        t1 = f.add(&t2, &t2);
        t2 = f.add(&t1, &t2);
        y3 = f.sub(&y3, &t2);
        y3 = f.sub(&y3, &t0);
        t1 = f.add(&y3, &y3);
        y3 = f.add(&t1, &y3);
        t1 = f.add(&t0, &t0);
        t0 = f.add(&t1, &t0);
        t0 = f.sub(&t0, &t2);
        t1 = f.mul(&t4, &y3);
        t2 = f.mul(&t0, &y3);
        y3 = f.mul(&x3, &z3);
        y3 = f.add(&y3, &t2);
        x3 = f.mul(&t3, &x3);
        x3 = f.sub(&x3, &t1);
        z3 = f.mul(&t4, &z3);
        t1 = f.mul(&t3, &t0);
        z3 = f.add(&z3, &t1);
        [x3, y3, z3]
    }

    /// k·G with a Montgomery ladder over complete formulas: the same
    /// sequence of field operations for every scalar of the curve's size.
    pub fn mul_base_ct(&self, k: &BigUint) -> Option<(BigUint, BigUint)> {
        self.mul_ct(k, &self.g)
    }

    /// k·q in the same way, for a point of the curve.
    pub fn mul_ct(&self, k: &BigUint, q: &(BigUint, BigUint)) -> Option<(BigUint, BigUint)> {
        let f = Field::new(&self.p);
        let b = f.from_big(&self.b);
        let mut r0 = [f.zero(), f.one(), f.zero()];
        let mut r1 = [f.from_big(&q.0), f.from_big(&q.1), f.one()];
        let bits = self.n.bits();
        for i in (0..bits).rev() {
            let bit = k.bit(i) as u32;
            for c in 0..3 {
                Field::cswap(&mut r0[c], &mut r1[c], bit);
            }
            r1 = Self::add_complete(&f, &b, &r0, &r1);
            r0 = Self::add_complete(&f, &b, &r0, &r0);
            for c in 0..3 {
                Field::cswap(&mut r0[c], &mut r1[c], bit);
            }
        }
        if f.is_zero(&r0[2]) {
            return None;
        }
        let zi = f.inv(&r0[2]);
        Some((f.to_big(&f.mul(&r0[0], &zi)), f.to_big(&f.mul(&r0[1], &zi))))
    }

    /// The digest as an integer, truncated to the bit length of n.
    fn hash_int(&self, digest: &[u8]) -> BigUint {
        let e = BigUint::from_be(digest);
        let nb = self.n.bits();
        if digest.len() * 8 > nb {
            e.shr(digest.len() * 8 - nb)
        } else {
            e
        }
    }

    pub fn verify(&self, q: &(BigUint, BigUint), digest: &[u8], r: &BigUint, s: &BigUint) -> bool {
        let one = BigUint::from_u64(1);
        if *r < one || *r >= self.n || *s < one || *s >= self.n {
            return false;
        }
        let e = self.hash_int(digest).rem(&self.n);
        let w = s.modinv_prime(&self.n);
        let u1 = e.mod_mul(&w, &self.n);
        let u2 = r.mod_mul(&w, &self.n);
        let g = self.lift(&self.g.0, &self.g.1);
        let qj = self.lift(&q.0, &q.1);
        match self.affine(&self.double_mul(&u1, &g, &u2, &qj)) {
            Some((x, _)) => x.rem(&self.n) == *r,
            None => false,
        }
    }

    /// Signs a digest with private key `d`, nonce from RFC 6979 using `alg`.
    /// The nonce and key only meet constant-time arithmetic.
    pub fn sign(&self, d: &BigUint, digest: &[u8], alg: HashAlg) -> Option<(BigUint, BigUint)> {
        let e = self.hash_int(digest).rem(&self.n);
        let fnn = Field::new(&self.n);
        let fd = fnn.from_big(d);
        let fe = fnn.from_big(&e);
        let mut gen = Rfc6979::new(self, d, digest, alg);
        for _ in 0..64 {
            let k = gen.next();
            let (x, _) = self.mul_base_ct(&k)?;
            let r = x.rem(&self.n);
            if r.is_zero() {
                continue;
            }
            let kinv = fnn.inv(&fnn.from_big(&k));
            let s = fnn.to_big(&fnn.mul(&kinv, &fnn.add(&fe, &fnn.mul(&fnn.from_big(&r), &fd))));
            if s.is_zero() {
                continue;
            }
            return Some((r, s));
        }
        None
    }
}

/// Deterministic nonce generator (RFC 6979 §3.2).
struct Rfc6979 {
    alg: HashAlg,
    k: Vec<u8>,
    v: Vec<u8>,
    qlen: usize,
    n: BigUint,
}

impl Rfc6979 {
    fn new(c: &Curve, d: &BigUint, digest: &[u8], alg: HashAlg) -> Self {
        let qlen = c.n.bits();
        let rlen = qlen.div_ceil(8);
        let x = d.to_be(rlen);
        let h1 = c.hash_int(digest).rem(&c.n).to_be(rlen);
        let hl = alg.output_len();
        let mut v = vec![1u8; hl];
        let mut k = vec![0u8; hl];
        k = hmac(alg, &k, &[&v, &[0], &x, &h1]);
        v = hmac(alg, &k, &[&v]);
        k = hmac(alg, &k, &[&v, &[1], &x, &h1]);
        v = hmac(alg, &k, &[&v]);
        Rfc6979 { alg, k, v, qlen, n: c.n.clone() }
    }

    fn next(&mut self) -> BigUint {
        loop {
            let mut t = Vec::new();
            while t.len() * 8 < self.qlen {
                self.v = hmac(self.alg, &self.k, &[&self.v]);
                t.extend_from_slice(&self.v);
            }
            let mut k = BigUint::from_be(&t);
            if t.len() * 8 > self.qlen {
                k = k.shr(t.len() * 8 - self.qlen);
            }
            if !k.is_zero() && k < self.n {
                // Prepare for a possible retry.
                self.k = hmac(self.alg, &self.k, &[&self.v, &[0]]);
                self.v = hmac(self.alg, &self.k, &[&self.v]);
                return k;
            }
            self.k = hmac(self.alg, &self.k, &[&self.v, &[0]]);
            self.v = hmac(self.alg, &self.k, &[&self.v]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generators_are_on_their_curves_with_order_n() {
        for c in [p256(), p384(), p521()] {
            assert!(c.on_curve(&c.g.0, &c.g.1), "{}", c.name);
            let g = c.lift(&c.g.0, &c.g.1);
            assert!(c.scalar_mul(&c.n, &g).z.is_zero(), "{}", c.name);
        }
    }

    #[test]
    fn rfc6979_p256_sha256_sample() {
        // RFC 6979 appendix A.2.5, message "sample".
        let c = p256();
        let d = h("c9afa9d845ba75166b5c215767b1d6934e50c3db36e89b127b8a622b120f6721");
        let (ux, uy) = c.public_key(&d).unwrap();
        assert_eq!(ux, h("60fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb6"));
        assert_eq!(uy, h("7903fe1008b8bc99a41ae9e95628bc64f2f1b20c2d7e9f5177a3c294d4462299"));
        let digest = super::super::sha256(b"sample");
        let (r, s) = c.sign(&d, &digest, HashAlg::Sha256).unwrap();
        assert_eq!(r, h("efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716"));
        assert_eq!(s, h("f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8"));
        assert!(c.verify(&(ux.clone(), uy.clone()), &digest, &r, &s));
        assert!(!c.verify(&(ux, uy), &super::super::sha256(b"samplf"), &r, &s));
    }

    #[test]
    fn constant_time_ladder_matches() {
        for c in [p256(), p384(), p521()] {
            let g = c.lift(&c.g.0, &c.g.1);
            for k in [BigUint::from_u64(1), BigUint::from_u64(2), BigUint::from_u64(0xdead_beef), c.n.sub(&BigUint::from_u64(1)), h("123456789abcdef0123456789abcdef")] {
                assert_eq!(c.mul_base_ct(&k), c.affine(&c.scalar_mul(&k, &g)), "{} k={k:?}", c.name);
            }
            assert_eq!(c.mul_base_ct(&c.n), None);
        }
    }

    #[test]
    fn compressed_points() {
        let c = p384();
        let (x, y) = (c.g.0.clone(), c.g.1.clone());
        let mut comp = vec![if y.is_odd() { 3 } else { 2 }];
        comp.extend(x.to_be(c.size));
        assert_eq!(c.decode_point(&comp), Some((x.clone(), y.clone())));
        assert_eq!(c.decode_point(&c.encode_point(&x, &y)), Some((x, y)));
    }
}
