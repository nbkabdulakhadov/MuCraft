//! Arbitrary-precision signed integers for the JavaScript `BigInt` type:
//! sign and magnitude over [`BigUint`], with the two's-complement bitwise
//! operators and the conversions the language defines.

use crate::crypt::bigint::BigUint;
use std::cmp::Ordering;

/// A signed big integer; zero is never negative.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct BigInt {
    neg: bool,
    mag: BigUint,
}

/// Numbers of more bits are refused, as Firefox does.
const MOST_BITS: usize = 1 << 20;

fn small(v: u64) -> BigUint {
    BigUint::from_u64(v)
}

impl BigInt {
    pub fn zero() -> BigInt {
        BigInt::default()
    }

    fn make(neg: bool, mag: BigUint) -> BigInt {
        BigInt { neg: neg && !mag.is_zero(), mag }
    }

    pub fn from_i64(v: i64) -> BigInt {
        BigInt::make(v < 0, small(v.unsigned_abs()))
    }

    pub fn is_zero(&self) -> bool {
        self.mag.is_zero()
    }

    pub fn is_negative(&self) -> bool {
        self.neg
    }

    /// The BigInt of an integral finite number (NumberToBigInt).
    pub fn from_f64(f: f64) -> Option<BigInt> {
        if !f.is_finite() || f.fract() != 0.0 {
            return None;
        }
        let bits = f.abs().to_bits();
        let exp = ((bits >> 52) & 0x7ff) as i64;
        if exp == 0 {
            return Some(BigInt::zero()); // zero (subnormals are not integers)
        }
        let mant = (bits & ((1u64 << 52) - 1)) | (1u64 << 52);
        let shift = exp - 1075;
        let mag = if shift >= 0 { small(mant).shl(shift as usize) } else { small(mant >> (-shift) as u32) };
        Some(BigInt::make(f < 0.0, mag))
    }

    /// The nearest number (round half to even, via the decimal text).
    pub fn to_f64(&self) -> f64 {
        if self.mag.bits() <= 53 {
            let v = self.mag.limbs().iter().rev().fold(0u64, |a, &l| (a << 32) | l as u64) as f64;
            return if self.neg { -v } else { v };
        }
        if self.mag.bits() > 1100 {
            return if self.neg { f64::NEG_INFINITY } else { f64::INFINITY };
        }
        self.to_string_radix(10).parse().unwrap_or(f64::NAN)
    }

    /// The digits of a literal (no sign, no prefix, no separators).
    pub fn from_digits(d: &str, radix: u32) -> Option<BigInt> {
        if d.is_empty() {
            return None;
        }
        let mut mag = BigUint::zero();
        // As many digits at a time as are sure to fit in 32 bits.
        let (mut value, mut scale) = (0u64, 1u64);
        for c in d.chars() {
            value = value * radix as u64 + c.to_digit(radix)? as u64;
            scale *= radix as u64;
            if scale * radix as u64 > u32::MAX as u64 {
                mag = mag.mul(&small(scale)).add(&small(value));
                (value, scale) = (0, 1);
                if mag.bits() > MOST_BITS {
                    return None;
                }
            }
        }
        Some(BigInt::make(false, mag.mul(&small(scale)).add(&small(value))))
    }

    /// StringToBigInt: whitespace-trimmed decimal (with sign) or
    /// 0x / 0o / 0b digits; the empty string is 0.
    pub fn parse(s: &str) -> Option<BigInt> {
        let t = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if t.is_empty() {
            return Some(BigInt::zero());
        }
        let lower = t.to_ascii_lowercase();
        for (p, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
            if let Some(d) = lower.strip_prefix(p) {
                return BigInt::from_digits(d, radix);
            }
        }
        let (neg, d) = match t.as_bytes()[0] {
            b'-' => (true, &t[1..]),
            b'+' => (false, &t[1..]),
            _ => (false, t),
        };
        let v = BigInt::from_digits(d, 10)?;
        Some(if neg { v.neg() } else { v })
    }

    pub fn to_string_radix(&self, radix: u32) -> String {
        if self.mag.is_zero() {
            return "0".into();
        }
        // Peel off chunks of digits that fit in a u32.
        let mut chunk = radix as u64;
        let mut per = 1;
        while chunk * (radix as u64) <= u32::MAX as u64 {
            chunk *= radix as u64;
            per += 1;
        }
        let div = small(chunk);
        let mut parts: Vec<u64> = Vec::new();
        let mut m = self.mag.clone();
        while !m.is_zero() {
            let (q, r) = m.divrem(&div);
            parts.push(r.limbs().first().copied().unwrap_or(0) as u64);
            m = q;
        }
        let digit = |v: u64| std::char::from_digit(v as u32, radix).unwrap();
        let mut out = String::new();
        if self.neg {
            out.push('-');
        }
        for (i, p) in parts.iter().rev().enumerate() {
            let mut ds = Vec::new();
            let mut v = *p;
            for _ in 0..per {
                ds.push(digit(v % radix as u64));
                v /= radix as u64;
                if v == 0 && i == 0 {
                    break;
                }
            }
            out.extend(ds.iter().rev());
        }
        out
    }

    pub fn neg(&self) -> BigInt {
        BigInt::make(!self.neg, self.mag.clone())
    }

    pub fn add(&self, o: &BigInt) -> BigInt {
        if self.neg == o.neg {
            return BigInt::make(self.neg, self.mag.add(&o.mag));
        }
        match self.mag.cmp(&o.mag) {
            Ordering::Less => BigInt::make(o.neg, o.mag.sub(&self.mag)),
            _ => BigInt::make(self.neg, self.mag.sub(&o.mag)),
        }
    }

    pub fn sub(&self, o: &BigInt) -> BigInt {
        self.add(&o.neg())
    }

    /// None where the size would be absurd.
    pub fn mul(&self, o: &BigInt) -> Option<BigInt> {
        (self.mag.bits() + o.mag.bits() <= MOST_BITS + 1).then(|| BigInt::make(self.neg != o.neg, self.mag.mul(&o.mag)))
    }

    /// Truncating division and remainder (the remainder has the dividend's
    /// sign); None for division by zero.
    pub fn divrem(&self, o: &BigInt) -> Option<(BigInt, BigInt)> {
        if o.is_zero() {
            return None;
        }
        let (q, r) = self.mag.divrem(&o.mag);
        Some((BigInt::make(self.neg != o.neg, q), BigInt::make(self.neg, r)))
    }

    /// `self ** e`; None for a negative exponent or an absurd size.
    pub fn pow(&self, e: &BigInt) -> Option<BigInt> {
        if e.neg {
            return None;
        }
        if e.is_zero() {
            return Some(BigInt::from_i64(1));
        }
        if self.mag.bits() <= 1 {
            // 0, 1 or -1.
            let odd = e.mag.is_odd();
            return Some(BigInt::make(self.neg && odd, self.mag.clone()));
        }
        if e.mag.bits() > 32 {
            return None;
        }
        let mut n = e.mag.limbs().first().copied().unwrap_or(0);
        if (self.mag.bits() as u64 - 1) * n as u64 >= MOST_BITS as u64 {
            return None;
        }
        let neg = self.neg && n & 1 == 1;
        let mut base = self.mag.clone();
        let mut acc = small(1);
        while n > 0 {
            if n & 1 == 1 {
                acc = acc.mul(&base);
            }
            n >>= 1;
            if n > 0 {
                base = base.mul(&base);
            }
        }
        Some(BigInt::make(neg, acc))
    }

    pub fn cmp(&self, o: &BigInt) -> Ordering {
        match (self.neg, o.neg) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => self.mag.cmp(&o.mag),
            (true, true) => o.mag.cmp(&self.mag),
        }
    }

    /// Compares with a number; None when it is NaN.
    pub fn cmp_f64(&self, f: f64) -> Option<Ordering> {
        if f.is_nan() {
            return None;
        }
        if f.is_infinite() {
            return Some(if f > 0.0 { Ordering::Less } else { Ordering::Greater });
        }
        let fl = f.floor();
        let b = BigInt::from_f64(fl).unwrap_or_default();
        Some(match self.cmp(&b) {
            Ordering::Equal if fl == f => Ordering::Equal,
            Ordering::Equal | Ordering::Less => Ordering::Less,
            Ordering::Greater => Ordering::Greater,
        })
    }

    /// Two's complement limbs over `w` limbs.
    fn twos(&self, w: usize) -> Vec<u32> {
        let mut l: Vec<u32> = self.mag.limbs().to_vec();
        l.resize(w, 0);
        if self.neg {
            let mut carry = 1u64;
            for x in l.iter_mut() {
                let v = (!*x) as u64 + carry;
                *x = v as u32;
                carry = v >> 32;
            }
        }
        l
    }

    fn from_twos(mut l: Vec<u32>) -> BigInt {
        let neg = l.last().is_some_and(|x| x >> 31 == 1);
        if neg {
            let mut carry = 1u64;
            for x in l.iter_mut() {
                let v = (!*x) as u64 + carry;
                *x = v as u32;
                carry = v >> 32;
            }
        }
        BigInt::make(neg, BigUint::from_limbs(l))
    }

    fn bitwise(&self, o: &BigInt, f: impl Fn(u32, u32) -> u32) -> BigInt {
        let w = self.mag.limbs().len().max(o.mag.limbs().len()) + 1;
        let (a, b) = (self.twos(w), o.twos(w));
        BigInt::from_twos(a.iter().zip(&b).map(|(x, y)| f(*x, *y)).collect())
    }

    pub fn and(&self, o: &BigInt) -> BigInt {
        self.bitwise(o, |x, y| x & y)
    }
    pub fn or(&self, o: &BigInt) -> BigInt {
        self.bitwise(o, |x, y| x | y)
    }
    pub fn xor(&self, o: &BigInt) -> BigInt {
        self.bitwise(o, |x, y| x ^ y)
    }
    /// `~x` = -x - 1.
    pub fn not(&self) -> BigInt {
        self.neg().sub(&BigInt::from_i64(1))
    }

    /// `self << n` for any sign of `n` (a right shift rounds down).
    pub fn shl(&self, n: &BigInt) -> Option<BigInt> {
        if n.neg {
            return Some(self.shr(&n.neg()));
        }
        if n.mag.bits() > 31 {
            return if self.is_zero() { Some(BigInt::zero()) } else { None };
        }
        let k = n.mag.limbs().first().copied().unwrap_or(0) as usize;
        if self.mag.bits() + k > MOST_BITS {
            return None;
        }
        Some(BigInt::make(self.neg, self.mag.shl(k)))
    }

    /// `self >> n` (floor division by 2^n).
    pub fn shr(&self, n: &BigInt) -> BigInt {
        if n.neg {
            return self.shl(&n.neg()).unwrap_or_default();
        }
        let k = if n.mag.bits() > 31 { usize::MAX } else { n.mag.limbs().first().copied().unwrap_or(0) as usize };
        if !self.neg {
            return if k >= self.mag.bits() { BigInt::zero() } else { BigInt::make(false, self.mag.shr(k)) };
        }
        // floor(-m / 2^k) = -(((m - 1) >> k) + 1)
        let m1 = self.mag.sub(&small(1));
        let q = if k >= m1.bits() { BigUint::zero() } else { m1.shr(k) };
        BigInt::make(true, q.add(&small(1)))
    }

    fn pow2(bits: usize) -> BigUint {
        small(1).shl(bits)
    }

    /// BigInt.asUintN: `self` modulo 2^bits; None where that is of an absurd
    /// size.
    pub fn as_uint_n(&self, bits: usize) -> Option<BigInt> {
        if !self.neg && self.mag.bits() <= bits {
            return Some(self.clone());
        }
        (bits <= MOST_BITS || self.is_zero()).then(|| self.wrapped(bits))
    }

    fn wrapped(&self, bits: usize) -> BigInt {
        if bits == 0 {
            return BigInt::zero();
        }
        let m = Self::pow2(bits);
        let r = self.mag.divrem(&m).1;
        if self.neg && !r.is_zero() {
            BigInt::make(false, m.sub(&r))
        } else {
            BigInt::make(false, r)
        }
    }

    /// BigInt.asIntN: `self` wrapped to a signed `bits`-bit integer.
    pub fn as_int_n(&self, bits: usize) -> BigInt {
        if bits == 0 {
            return BigInt::zero();
        }
        if self.mag.bits() < bits {
            return self.clone();
        }
        let u = self.wrapped(bits);
        if u.mag.bits() == bits {
            BigInt::make(false, u.mag).sub(&BigInt::make(false, Self::pow2(bits)))
        } else {
            u
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(s: &str) -> BigInt {
        BigInt::parse(s).unwrap()
    }

    #[test]
    fn arithmetic_and_text() {
        let x = b("123456789012345678901234567890");
        assert_eq!(x.mul(&x).unwrap().to_string_radix(10), "15241578753238836750495351562536198787501905199875019052100");
        assert_eq!(b("-7").divrem(&b("2")).map(|(q, r)| (q.to_string_radix(10), r.to_string_radix(10))), Some(("-3".into(), "-1".into())));
        assert_eq!(b("255").to_string_radix(16), "ff");
        assert_eq!(b("0x1f").to_string_radix(2), "11111");
        assert_eq!(b("2").pow(&b("100")).unwrap().to_string_radix(10), "1267650600228229401496703205376");
        assert_eq!(b("-5").and(&b("3")).to_string_radix(10), "3");
        assert_eq!(b("-5").or(&b("3")).to_string_radix(10), "-5");
        assert_eq!(b("-5").xor(&b("3")).to_string_radix(10), "-8");
        assert_eq!(b("-5").shr(&b("1")).to_string_radix(10), "-3");
        assert_eq!(b("5").not().to_string_radix(10), "-6");
        assert_eq!(b("-1").as_uint_n(8).unwrap().to_string_radix(10), "255");
        assert_eq!(b("255").as_int_n(8).to_string_radix(10), "-1");
        assert_eq!(b("128").as_int_n(8).to_string_radix(10), "-128");
        assert_eq!(BigInt::from_f64(1e20).unwrap().to_string_radix(10), "100000000000000000000");
        assert_eq!(b("9007199254740993").to_f64(), 9007199254740992.0);
        assert_eq!(b("10").cmp_f64(10.5), Some(Ordering::Less));
        assert_eq!(b("-10").cmp_f64(-10.5), Some(Ordering::Greater));
        assert!(BigInt::parse("12x").is_none());
        // Up to a size, and at once.
        let e = b("12").pow(&b("1552")).unwrap();
        assert!(b("2").pow(&e).is_none() && b("12").pow(&b("2408704")).is_none() && b("2").pow(&b("1048575")).is_some());
        assert!(e.as_uint_n(usize::MAX).is_some() && e.neg().as_uint_n(usize::MAX).is_none() && e.neg().as_int_n(usize::MAX) == e.neg());
        assert_eq!(b("  -42 ").to_string_radix(10), "-42");
    }
}
