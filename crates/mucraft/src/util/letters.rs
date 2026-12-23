//! What a glyph stands for: a character or a few, without memory of their
//! own. A page has thousands of them.

#[derive(Clone)]
pub struct Letters(Kept);

#[derive(Clone)]
enum Kept {
    /// So many bytes of the array.
    Few(u8, [u8; FEW]),
    Many(Box<str>),
}

const FEW: usize = 22;

impl From<&str> for Letters {
    fn from(s: &str) -> Letters {
        let mut b = [0; FEW];
        match b.get_mut(..s.len()) {
            Some(to) => {
                to.copy_from_slice(s.as_bytes());
                Letters(Kept::Few(s.len() as u8, b))
            }
            None => Letters(Kept::Many(s.into())),
        }
    }
}

impl From<char> for Letters {
    fn from(c: char) -> Letters {
        let mut b = [0; FEW];
        let n = c.encode_utf8(&mut b).len();
        Letters(Kept::Few(n as u8, b))
    }
}

impl std::ops::Deref for Letters {
    type Target = str;
    #[inline]
    fn deref(&self) -> &str {
        match &self.0 {
            // SAFETY: the first `n` bytes are those of a `str`.
            Kept::Few(n, b) => unsafe { std::str::from_utf8_unchecked(&b[..*n as usize]) },
            Kept::Many(s) => s,
        }
    }
}

impl std::fmt::Debug for Letters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&**self, f)
    }
}

impl std::fmt::Display for Letters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self)
    }
}

impl PartialEq for Letters {
    fn eq(&self, o: &Letters) -> bool {
        **self == **o
    }
}

impl Eq for Letters {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn few_and_many() {
        for s in ["", "a", "ffi", "\u{10FFFF}", &"é".repeat(11), &"é".repeat(12), &"x".repeat(23)] {
            let l = Letters::from(s);
            assert_eq!((&*l, l.clone(), format!("{l}")), (s, l.clone(), s.to_string()));
            assert_eq!(matches!(l.0, Kept::Many(_)), s.len() > FEW);
        }
        assert_eq!(Letters::from('ж'), Letters::from("ж"));
        assert_eq!(std::mem::size_of::<Letters>(), std::mem::size_of::<String>());
    }
}
