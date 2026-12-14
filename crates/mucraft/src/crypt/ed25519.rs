//! Ed25519 signatures (RFC 8032): key derivation, signing and verification
//! on the twisted Edwards curve over GF(2^255 - 19), extended coordinates.

use super::bigint::BigUint;
use super::ct::{Fe, Field};
use super::sha512;
use std::sync::OnceLock;

struct Consts {
    p: BigUint,
    d2: BigUint,
    d: BigUint,
    l: BigUint,
    sqrt_m1: BigUint,
    base: Point,
}

#[derive(Clone)]
struct Point {
    x: BigUint,
    y: BigUint,
    z: BigUint,
    t: BigUint,
}

fn c() -> &'static Consts {
    static C: OnceLock<Consts> = OnceLock::new();
    C.get_or_init(|| {
        let one = BigUint::from_u64(1);
        let p = one.shl(255).sub(&BigUint::from_u64(19));
        // d = -121665 / 121666
        let d = p.sub(&BigUint::from_u64(121665)).mod_mul(&BigUint::from_u64(121666).modinv_prime(&p), &p);
        let l = one.shl(252).add(&BigUint::from_hex("14def9dea2f79cd65812631a5cf5d3ed"));
        let sqrt_m1 = BigUint::from_u64(2).modpow(&p.sub(&one).shr(2), &p);
        // Base point: y = 4/5, x even.
        let by = BigUint::from_u64(4).mod_mul(&BigUint::from_u64(5).modinv_prime(&p), &p);
        let mut cs = Consts { d2: d.mod_add(&d, &p), d, p, l, sqrt_m1, base: Point { x: BigUint::zero(), y: BigUint::zero(), z: one.clone(), t: BigUint::zero() } };
        let bx = recover_x(&cs, &by, false).expect("base point");
        cs.base = Point { t: bx.mod_mul(&by, &cs.p), x: bx, y: by, z: one };
        cs
    })
}

fn recover_x(c: &Consts, y: &BigUint, sign: bool) -> Option<BigUint> {
    let p = &c.p;
    if y >= p {
        return None;
    }
    let one = BigUint::from_u64(1);
    let y2 = y.mod_mul(y, p);
    let u = y2.mod_sub(&one, p);
    let v = c.d.mod_mul(&y2, p).mod_add(&one, p);
    // x = (u/v)^((p+3)/8)
    let x2 = u.mod_mul(&v.modinv_prime(p), p);
    if x2.is_zero() {
        return if sign { None } else { Some(BigUint::zero()) };
    }
    let mut x = x2.modpow(&p.add(&BigUint::from_u64(3)).shr(3), p);
    if x.mod_mul(&x, p) != x2 {
        x = x.mod_mul(&c.sqrt_m1, p);
    }
    if x.mod_mul(&x, p) != x2 {
        return None;
    }
    if x.is_odd() != sign {
        x = p.sub(&x);
    }
    Some(x)
}

fn add(a: &Point, b: &Point) -> Point {
    let c = c();
    let p = &c.p;
    let m = |x: &BigUint, y: &BigUint| x.mod_mul(y, p);
    let aa = m(&a.y.mod_sub(&a.x, p), &b.y.mod_sub(&b.x, p));
    let bb = m(&a.y.mod_add(&a.x, p), &b.y.mod_add(&b.x, p));
    let cc = m(&m(&a.t, &c.d2), &b.t);
    let dd = m(&a.z, &b.z.mod_add(&b.z, p));
    let e = bb.mod_sub(&aa, p);
    let f = dd.mod_sub(&cc, p);
    let g = dd.mod_add(&cc, p);
    let h = bb.mod_add(&aa, p);
    Point { x: m(&e, &f), y: m(&g, &h), t: m(&e, &h), z: m(&f, &g) }
}

fn scalar_mul(k: &BigUint, pt: &Point) -> Point {
    let one = BigUint::from_u64(1);
    // Montgomery ladder: the same operations for every bit (public data).
    let mut r0 = Point { x: BigUint::zero(), y: one.clone(), z: one, t: BigUint::zero() };
    let mut r1 = pt.clone();
    for i in (0..256).rev() {
        if k.bit(i) {
            r0 = add(&r0, &r1);
            r1 = add(&r1, &r1);
        } else {
            r1 = add(&r0, &r1);
            r0 = add(&r0, &r0);
        }
    }
    r0
}

/// k·B for a secret scalar: ladder over the unified (complete) extended
/// coordinates formula in constant-time field arithmetic; returns the
/// encoded point.
fn mul_base_ct(k: &BigUint) -> [u8; 32] {
    let c = c();
    let f = Field::new(&c.p);
    let d2 = f.from_big(&c.d2);
    let add = |a: &[Fe; 4], b: &[Fe; 4]| -> [Fe; 4] {
        let aa = f.mul(&f.sub(&a[1], &a[0]), &f.sub(&b[1], &b[0]));
        let bb = f.mul(&f.add(&a[1], &a[0]), &f.add(&b[1], &b[0]));
        let cc = f.mul(&f.mul(&a[3], &d2), &b[3]);
        let dd = f.mul(&a[2], &f.add(&b[2], &b[2]));
        let e = f.sub(&bb, &aa);
        let ff = f.sub(&dd, &cc);
        let g = f.add(&dd, &cc);
        let h = f.add(&bb, &aa);
        [f.mul(&e, &ff), f.mul(&g, &h), f.mul(&ff, &g), f.mul(&e, &h)]
    };
    // [X, Y, Z, T]
    let mut r0 = [f.zero(), f.one(), f.one(), f.zero()];
    let mut r1 = [f.from_big(&c.base.x), f.from_big(&c.base.y), f.one(), f.from_big(&c.base.t)];
    for i in (0..256).rev() {
        let bit = k.bit(i) as u32;
        for j in 0..4 {
            Field::cswap(&mut r0[j], &mut r1[j], bit);
        }
        r1 = add(&r0, &r1);
        r0 = add(&r0, &r0);
        for j in 0..4 {
            Field::cswap(&mut r0[j], &mut r1[j], bit);
        }
    }
    let zi = f.inv(&r0[2]);
    let x = f.to_big(&f.mul(&r0[0], &zi));
    let y = f.to_big(&f.mul(&r0[1], &zi));
    let mut out = le(&y);
    if x.is_odd() {
        out[31] |= 0x80;
    }
    out
}

/// A 64-byte little-endian hash reduced modulo L in constant time.
fn reduce_l(f: &Field, h: &[u8]) -> Fe {
    let lo = from_le(&h[..32]);
    let hi = from_le(&h[32..64]);
    let c256 = f.from_big(&BigUint::from_u64(1).shl(256).rem(&c().l));
    f.add(&f.mul(&f.from_big(&hi), &c256), &f.from_big(&lo))
}

fn encode(pt: &Point) -> [u8; 32] {
    let c = c();
    let zi = pt.z.modinv_prime(&c.p);
    let x = pt.x.mod_mul(&zi, &c.p);
    let y = pt.y.mod_mul(&zi, &c.p);
    let mut out: [u8; 32] = le(&y);
    if x.is_odd() {
        out[31] |= 0x80;
    }
    out
}

fn decode(b: &[u8; 32]) -> Option<Point> {
    let c = c();
    let sign = b[31] & 0x80 != 0;
    let mut yb = *b;
    yb[31] &= 0x7F;
    let y = from_le(&yb);
    let x = recover_x(c, &y, sign)?;
    Some(Point { t: x.mod_mul(&y, &c.p), x, y, z: BigUint::from_u64(1) })
}

fn from_le(b: &[u8]) -> BigUint {
    let mut v = b.to_vec();
    v.reverse();
    BigUint::from_be(&v)
}

fn le(v: &BigUint) -> [u8; 32] {
    let mut b = v.to_be(32);
    b.reverse();
    b.try_into().unwrap()
}

fn expand(seed: &[u8; 32]) -> (BigUint, [u8; 32]) {
    let h = sha512(seed);
    let mut a: [u8; 32] = h[..32].try_into().unwrap();
    a[0] &= 248;
    a[31] &= 127;
    a[31] |= 64;
    (from_le(&a), h[32..].try_into().unwrap())
}

/// The public key of a 32-byte private seed.
pub fn public_key(seed: &[u8; 32]) -> [u8; 32] {
    let (a, _) = expand(seed);
    mul_base_ct(&a)
}

pub fn sign(seed: &[u8; 32], msg: &[u8]) -> [u8; 64] {
    let c = c();
    let fl = Field::new(&c.l);
    let (a, prefix) = expand(seed);
    let pk = mul_base_ct(&a);
    let mut h = super::Sha512::new();
    h.update(&prefix);
    h.update(msg);
    let r = reduce_l(&fl, &h.finalize());
    let rp = mul_base_ct(&fl.to_big(&r));
    let mut h = super::Sha512::new();
    h.update(&rp);
    h.update(&pk);
    h.update(msg);
    let k = reduce_l(&fl, &h.finalize());
    let s = fl.to_big(&fl.add(&r, &fl.mul(&k, &fl.from_big(&a))));
    let mut out = [0u8; 64];
    out[..32].copy_from_slice(&rp);
    out[32..].copy_from_slice(&le(&s));
    out
}

pub fn verify(public: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    let c = c();
    let (Ok(pk), true) = (<[u8; 32]>::try_from(public), sig.len() == 64) else { return false };
    let Some(a) = decode(&pk) else { return false };
    let rb: [u8; 32] = sig[..32].try_into().unwrap();
    if decode(&rb).is_none() {
        return false;
    }
    let s = from_le(&sig[32..]);
    if s >= c.l {
        return false;
    }
    let mut h = super::Sha512::new();
    h.update(&rb);
    h.update(&pk);
    h.update(msg);
    let k = from_le(&h.finalize()).rem(&c.l);
    let lhs = encode(&scalar_mul(&s, &c.base));
    let rhs = encode(&add(&decode(&rb).unwrap(), &scalar_mul(&k, &a)));
    lhs == rhs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn rfc8032_test1() {
        let seed: [u8; 32] = h("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60").try_into().unwrap();
        let pk = public_key(&seed);
        assert_eq!(pk.to_vec(), h("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"));
        let sig = sign(&seed, b"");
        assert_eq!(
            sig.to_vec(),
            h("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b")
        );
        assert!(verify(&pk, b"", &sig));
        assert!(!verify(&pk, b"x", &sig));
    }
}
