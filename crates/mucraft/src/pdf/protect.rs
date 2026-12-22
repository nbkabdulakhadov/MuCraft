//! Encryption of finished files: their objects stay where they are in
//! number and order, with strings and streams encrypted.

use super::document::{Document, WriteCrypt};
use super::incremental::{encrypt, encrypt_strings};
use super::object::{Dict, ObjRef, Object};
use super::writer::{write_dict, write_obj};
use super::xref::XrefEntry;
use crate::crypt::random_bytes;
use crate::crypt::security::{compute_legacy_entries, compute_v5_entries, CryptMethod};
use crate::error::{Error, Result};
use std::io::Write;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Algorithm {
    #[default]
    Aes256,
    Aes128,
    Rc4,
    /// RC4 with a key of 40 bits.
    Rc4Short,
}

/// What readers without the owner's password may do: a bit for each.
pub const PRINT: i32 = 1 << 2;
pub const MODIFY: i32 = 1 << 3;
pub const COPY: i32 = 1 << 4;
pub const ANNOTATE: i32 = 1 << 5;
pub const FILL: i32 = 1 << 8;
pub const ASSEMBLE: i32 = 1 << 10;
pub const PRINT_WELL: i32 = 1 << 11;
/// All of it, with the bits that are always set.
pub const ALL: i32 = -4;

/// A key and the dictionary that tells how to get it from a password.
pub struct Seal {
    dict: Dict,
    keys: WriteCrypt,
    id: Vec<u8>,
}

impl Seal {
    /// A new key. The password to open is empty when none is asked for, and
    /// without a password for the owner nobody can lift the restrictions.
    pub fn new(user: &str, owner: Option<&str>, algorithm: Algorithm, permissions: i32) -> Seal {
        let id = random_bytes(16);
        let nobody = random_bytes(32).iter().map(|b| format!("{b:02x}")).collect::<String>();
        let owner = owner.filter(|o| !o.is_empty()).unwrap_or(&nobody);
        let (v, r, bits, method) = match algorithm {
            Algorithm::Aes256 => (5, 6, 256, CryptMethod::AesV3),
            Algorithm::Aes128 => (4, 4, 128, CryptMethod::AesV2),
            Algorithm::Rc4 => (2, 3, 128, CryptMethod::Rc4),
            Algorithm::Rc4Short => (1, 2, 40, CryptMethod::Rc4),
        };
        let mut d = Dict::new();
        d.set(b"Filter", Object::name(b"Standard"));
        d.set(b"V", Object::Int(v));
        d.set(b"R", Object::Int(r));
        d.set(b"Length", Object::Int(bits));
        d.set(b"P", Object::Int(permissions as i64));
        if v >= 4 {
            let mut f = Dict::new();
            f.set(b"Type", Object::name(b"CryptFilter"));
            f.set(b"CFM", Object::name(if v == 5 { b"AESV3" } else { b"AESV2" }));
            f.set(b"AuthEvent", Object::name(b"DocOpen"));
            f.set(b"Length", Object::Int(bits / 8));
            let mut all = Dict::new();
            all.set(b"StdCF", Object::from(f));
            d.set(b"CF", Object::from(all));
            d.set(b"StmF", Object::name(b"StdCF"));
            d.set(b"StrF", Object::name(b"StdCF"));
        }
        let file_key = if v == 5 {
            let key: [u8; 32] = random_bytes(32).try_into().expect("32 bytes");
            let e = compute_v5_entries(6, user.as_bytes(), owner.as_bytes(), &key, permissions, true, &random_bytes(36).try_into().expect("36 bytes"));
            for (k, v) in [(&b"U"[..], &e.u), (b"UE", &e.ue), (b"O", &e.o), (b"OE", &e.oe), (b"Perms", &e.perms)] {
                d.set(k, Object::string(v));
            }
            key.to_vec()
        } else {
            let e = compute_legacy_entries(&legacy(user), &legacy(owner), r as i32, bits as u32, permissions, true, &id);
            d.set(b"O", Object::string(&e.o));
            d.set(b"U", Object::string(&e.u));
            e.file_key
        };
        Seal { dict: d, keys: WriteCrypt { file_key, stream_method: method, string_method: method, encrypt_metadata: true, encrypt_dict: None }, id }
    }

    /// That of a document that has been opened.
    pub fn of(doc: &Document) -> Option<Seal> {
        let keys = doc.write_crypt()?;
        let dict = match doc.trailer().get(b"Encrypt")? {
            Object::Ref(r) => doc.get(*r),
            o => o.clone(),
        };
        let id = doc.resolve(doc.trailer().get(b"ID").unwrap_or(&Object::Null)).as_array().and_then(|a| a.first().and_then(|o| o.as_string().map(|s| s.to_vec()))).unwrap_or_default();
        Some(Seal { dict: dict.as_dict()?.clone(), keys, id })
    }

    /// A file that is not encrypted, encrypted.
    pub fn close(&self, file: Vec<u8>) -> Result<Vec<u8>> {
        let doc = Document::from_bytes(file)?;
        if doc.is_encrypted() || doc.was_repaired() {
            return Err(Error::Unsupported("only sound files without encryption can be encrypted".into()));
        }
        let count = doc.object_count() as u32;
        let mut places: Vec<(usize, u32)> = Vec::new();
        // Type, and second and third field of each entry.
        let mut entries: Vec<(u8, u64, u64)> = vec![(0, 0, 65535); count as usize + 2];
        let mut packed = false;
        for n in 1..count {
            match doc.entry(n) {
                Some(XrefEntry::InFile { offset, .. }) => places.push((offset as usize, n)),
                Some(XrefEntry::InStream { stm, idx }) => {
                    entries[n as usize] = (2, stm as u64, idx as u64);
                    packed = true;
                }
                _ => {}
            }
        }
        places.sort_unstable();
        let mut out = doc.data()[..8.min(doc.data().len())].to_vec();
        out.extend_from_slice(b"\n%\xE2\xE3\xCF\xD3\n");
        for (_, n) in places {
            let r = ObjRef::new(n, 0);
            let o = doc.get(r);
            // The table is written anew.
            if o.is_null() || o.as_stream().is_some_and(|s| s.dict.is_type(b"XRef")) {
                continue;
            }
            entries[n as usize] = (1, out.len() as u64, 0);
            let _ = write!(out, "{n} 0 obj\n");
            match &o {
                Object::Stream(s) => {
                    let clear = !self.keys.encrypt_metadata && s.dict.is_type(b"Metadata");
                    let data = encrypt(if clear { CryptMethod::None } else { self.keys.stream_method }, &self.keys.file_key, r, &s.raw);
                    if let Object::Dict(d) = encrypt_strings(&Object::from(s.dict.clone()), &self.keys, r, 0) {
                        let mut d = (*d).clone();
                        d.set(b"Length", Object::Int(data.len() as i64));
                        write_dict(&mut out, &d);
                    }
                    out.extend_from_slice(b"\nstream\n");
                    out.extend_from_slice(&data);
                    out.extend_from_slice(b"\nendstream");
                }
                o => write_obj(&mut out, &encrypt_strings(o, &self.keys, r, 0)),
            }
            out.extend_from_slice(b"\nendobj\n");
        }
        entries[count as usize] = (1, out.len() as u64, 0);
        let _ = write!(out, "{count} 0 obj\n");
        write_dict(&mut out, &self.dict);
        out.extend_from_slice(b"\nendobj\n");

        let mut trailer = Dict::new();
        for k in [&b"Root"[..], b"Info"] {
            if let Some(v) = doc.trailer().get(k) {
                trailer.set(k, v.clone());
            }
        }
        trailer.set(b"Encrypt", Object::Ref(ObjRef::new(count, 0)));
        trailer.set(b"ID", Object::from(vec![Object::string(&self.id), Object::string(&crate::crypt::md5(&out))]));
        let start = out.len();
        if packed {
            entries[count as usize + 1] = (1, start as u64, 0);
            let w = (1..8).find(|b| start as u64 >> (8 * b) == 0).unwrap_or(8).max(3);
            let mut data = Vec::with_capacity(entries.len() * (w + 3));
            for (k, a, b) in &entries {
                data.push(*k);
                data.extend_from_slice(&a.to_be_bytes()[8 - w..]);
                data.extend_from_slice(&(*b as u16).to_be_bytes());
            }
            let data = crate::filter::flate_encode(&data, 9);
            trailer.set(b"Type", Object::name(b"XRef"));
            trailer.set(b"Size", Object::Int(entries.len() as i64));
            trailer.set(b"W", Object::from([1, w as i64, 2].map(Object::Int).to_vec()));
            trailer.set(b"Filter", Object::name(b"FlateDecode"));
            trailer.set(b"Length", Object::Int(data.len() as i64));
            let _ = write!(out, "{} 0 obj\n", count + 1);
            write_dict(&mut out, &trailer);
            out.extend_from_slice(b"\nstream\n");
            out.extend_from_slice(&data);
            out.extend_from_slice(b"\nendstream\nendobj\n");
        } else {
            entries.pop();
            let _ = write!(out, "xref\n0 {}\n", entries.len());
            for (k, a, b) in &entries {
                let _ = write!(out, "{a:010} {b:05} {} \n", if *k == 1 { 'n' } else { 'f' });
            }
            trailer.set(b"Size", Object::Int(entries.len() as i64));
            out.extend_from_slice(b"trailer\n");
            write_dict(&mut out, &trailer);
            out.push(b'\n');
        }
        let _ = write!(out, "startxref\n{start}\n%%EOF\n");
        Ok(out)
    }
}

/// A password as older files have it: in one byte for each letter.
pub(super) fn legacy(s: &str) -> Vec<u8> {
    if s.chars().all(|c| (c as u32) < 256) { s.chars().map(|c| c as u8).collect() } else { s.as_bytes().to_vec() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::shrink::{pages, Effort};
    use crate::pdf::writer::{clean, WriteOptions};

    #[test]
    fn closed_and_opened() {
        let c = "BT /F 12 Tf 10 50 Td (secret) Tj ET";
        let s = format!(
            "%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
             3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R /Resources << /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>\nendobj\n\
             4 0 obj\n<< /Length {} >>\nstream\n{c}\nendstream\nendobj\n5 0 obj\n<< /Title (A title) >>\nendobj\ntrailer << /Root 1 0 R /Info 5 0 R /Size 6 >>\n",
            c.len()
        );
        let doc = Document::from_bytes(s.into_bytes()).unwrap();
        let files = [clean(&doc, None, WriteOptions::default()).unwrap(), pages(&doc, None, Effort::Best).unwrap().into_vec(), clean(&doc, None, WriteOptions { object_streams: true, ..Default::default() }).unwrap()];
        for file in files {
            for algorithm in [Algorithm::Aes256, Algorithm::Aes128, Algorithm::Rc4, Algorithm::Rc4Short] {
                for (user, owner) in [("sésame", Some("own")), ("", Some("own")), ("open", None)] {
                    let out = Seal::new(user, owner, algorithm, ALL & !PRINT).close(file.clone()).unwrap();
                    assert!(!out.windows(6).any(|w| w == b"secret" || w == b"A titl"));
                    let read = |word: &str| {
                        let d = Document::from_bytes(out.clone()).unwrap();
                        assert!(!d.was_repaired());
                        (d.authenticate(word) && !d.needs_password()).then_some(d)
                    };
                    assert_eq!(read("").is_some(), user.is_empty());
                    if !user.is_empty() {
                        assert!(read("wrong").is_none());
                    }
                    let d = read(user).unwrap();
                    assert_eq!((d.info_string("Title").as_deref(), crate::text::extract_text(&d.page(0).unwrap()).trim()), (Some("A title"), "secret"));
                    assert!(!d.is_owner() && d.permissions() & PRINT == 0 && d.permissions() & COPY != 0);
                    if let Some(o) = owner.filter(|_| !user.is_empty()) {
                        assert!(read(o).unwrap().is_owner());
                    }
                    // Written anew, and closed with the same key.
                    let again = Seal::of(&d).unwrap().close(pages(&d, None, Effort::Quick).unwrap().into_vec()).unwrap();
                    let d = Document::from_bytes(again).unwrap();
                    assert!(d.authenticate(user) && crate::text::extract_text(&d.page(0).unwrap()).trim() == "secret");
                }
            }
        }
    }
}
