//! The PDF document: file buffer, cross reference, object cache, security
//! and page tree.

use super::lexer::{find_bytes, Lexer, Token};
use super::object::{Dict, ObjRef, Object, Stream};
use super::parser::{parse_indirect, parse_object};
use super::xref::{self, XrefEntry, XrefTable};
use crate::crypt::security::{self, CryptMethod, EncryptDict};
use crate::error::{Error, Result};
use crate::geom::Rect;
use crate::util::data::Data;
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

thread_local! {
    static RESOLVE_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Files from this size on are mapped by [`Document::open_mapped`].
const MAPPED: u64 = 8 << 20;

/// A decoded object stream.
struct ObjStm {
    data: Arc<[u8]>,
    /// (object number, offset relative to `data`)
    entries: Vec<(u32, usize)>,
}

struct CryptState {
    file_key: Vec<u8>,
    stream_method: CryptMethod,
    string_method: CryptMethod,
    encrypt_metadata: bool,
    /// Named crypt filters (for /Crypt filters on individual streams).
    filters: HashMap<Vec<u8>, CryptMethod>,
    owner: bool,
    permissions: i32,
}

/// Encryption parameters for writing objects into an encrypted file.
#[derive(Clone)]
pub(crate) struct WriteCrypt {
    pub file_key: Vec<u8>,
    pub stream_method: CryptMethod,
    pub string_method: CryptMethod,
    pub encrypt_metadata: bool,
    /// The encryption dictionary (never encrypted itself).
    pub encrypt_dict: Option<ObjRef>,
}

/// Where a page is, and what it has from the branches of the tree above it.
/// Its dictionary is read when it is asked for: there can be 100 000 pages.
struct PagePlace {
    at: Place,
    from: Arc<Inherited>,
}

enum Place {
    Object(ObjRef),
    /// Pages that are no objects of their own.
    Direct(Arc<Dict>),
}

#[derive(Default)]
struct Inherited {
    resources: Option<Object>,
    media_box: Option<Object>,
    crop_box: Option<Object>,
    rotate: Option<i64>,
}

impl Inherited {
    /// What a node of the tree has itself, or else from above.
    fn with(&self, doc: &Document, d: &Dict) -> Inherited {
        let own = |key: &[u8], above: &Option<Object>| d.get(key).or(above.as_ref()).cloned();
        Inherited {
            resources: own(b"Resources", &self.resources),
            media_box: own(b"MediaBox", &self.media_box),
            crop_box: own(b"CropBox", &self.crop_box),
            rotate: doc.dict_get_int(d, b"Rotate").or(self.rotate),
        }
    }
}

/// A page of the tree.
#[derive(Clone, Debug)]
pub struct PageNode {
    pub id: Option<ObjRef>,
    pub dict: Arc<Dict>,
    /// Inherited attributes resolved.
    pub resources: Option<Object>,
    pub media_box: Option<Object>,
    pub crop_box: Option<Object>,
    pub rotate: i64,
}

pub(crate) struct DocInner {
    pub data: Data,
    entries: Vec<Option<XrefEntry>>,
    cache: Vec<OnceLock<Object>>,
    pub trailer: Dict,
    objstm_cache: Mutex<HashMap<u32, Arc<ObjStm>>>,
    encrypt: Option<EncryptDict>,
    crypt: RwLock<Option<Arc<CryptState>>>,
    pub version: (u8, u8),
    pub repaired: bool,
    pages: OnceLock<Vec<PagePlace>>,
    pub(crate) resources: crate::render::cache::DocCaches,
}

/// A PDF document. Cheap to clone (shared), `Send + Sync`.
#[derive(Clone)]
pub struct Document {
    pub(crate) inner: Arc<DocInner>,
}

impl std::fmt::Debug for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Document(v{}.{}, {} objects)", self.inner.version.0, self.inner.version.1, self.inner.entries.len())
    }
}

impl Document {
    pub fn open(path: impl AsRef<std::path::Path>) -> Result<Document> {
        Document::from_data(crate::util::file::read(path.as_ref())?.into())
    }

    /// Opens a file without reading all of it into memory if it is a large
    /// one. Nobody may write to it as long as the document is in use:
    /// a program that reads what was cut off is ended by the system.
    pub fn open_mapped(path: impl AsRef<std::path::Path>) -> Result<Document> {
        let path = path.as_ref();
        if std::fs::metadata(path)?.len() < MAPPED {
            return Document::open(path);
        }
        Document::from_data(Data::map(path)?)
    }

    pub fn from_bytes(data: Vec<u8>) -> Result<Document> {
        Document::from_data(data.into())
    }

    pub fn from_shared(buf: Arc<[u8]>) -> Result<Document> {
        Document::from_data(buf.into())
    }

    fn from_data(buf: Data) -> Result<Document> {
        let (header_offset, version) = find_header(&buf);
        // First try the xref chain, then fall back to a full scan.
        let mut table = None;
        if let Some(start) = xref::find_startxref(&buf) {
            if let Ok(t) = xref::read_xref_chain(&buf, start, header_offset, &|s| decode_plain_stream(s)) {
                table = Some(t);
            }
        }
        let root = table.as_ref().and_then(|t| t.trailer.get(b"Root")?.as_ref());
        let doc = match table {
            Some(t) => {
                let d = Document::build(buf.clone(), t, version, false);
                if d.check_sane() {
                    Some(d)
                } else {
                    None
                }
            }
            None => None,
        };
        let mut doc = match doc {
            Some(d) if d.has_first_page() => d,
            // Read all of the file only to get a page out of it.
            Some(d) => Document::repair(buf, version, root).ok().filter(|r| r.page_count() > 0).unwrap_or(d),
            None => Document::repair(buf, version, root)?,
        };
        if let Some((d, filters)) = doc.read_security() {
            let inner = Arc::get_mut(&mut doc.inner).expect("document not yet shared");
            inner.encrypt = Some(d.clone());
            // Anything loaded so far was read without decryption: drop it.
            for c in inner.cache.iter_mut() {
                *c = OnceLock::new();
            }
            inner.objstm_cache.get_mut().unwrap().clear();
            doc.try_password_internal(&d, b"", filters);
        }
        Ok(doc)
    }

    fn build(buf: Data, t: XrefTable, version: (u8, u8), repaired: bool) -> Document {
        let n = t.entries.len();
        let mut cache = Vec::with_capacity(n);
        cache.resize_with(n, OnceLock::new);
        let encrypt = None;
        Document {
            inner: Arc::new(DocInner {
                data: buf,
                entries: t.entries,
                cache,
                trailer: t.trailer,
                objstm_cache: Mutex::new(HashMap::new()),
                encrypt,
                crypt: RwLock::new(None),
                version,
                repaired: repaired || t.repaired,
                pages: OnceLock::new(),
                resources: Default::default(),
            }),
        }
    }

    /// Basic validation that the xref we read makes sense.
    fn check_sane(&self) -> bool {
        let Some(root) = self.inner.trailer.get(b"Root").and_then(|o| o.as_ref()) else {
            return false;
        };
        // The root entry must point at an actual object.
        match self.entry(root.num) {
            Some(XrefEntry::InFile { offset, .. }) => {
                if !xref::object_at(&self.inner.data, offset as usize, root.num) {
                    return false;
                }
            }
            Some(XrefEntry::InStream { .. }) => {}
            _ => return false,
        }
        // Spot-check a handful of in-file offsets.
        let mut checked = 0;
        let mut bad = 0;
        let step = (self.inner.entries.len() / 16).max(1);
        for num in (1..self.inner.entries.len()).step_by(step) {
            if let Some(XrefEntry::InFile { offset, .. }) = self.entry(num as u32) {
                checked += 1;
                if !xref::object_at(&self.inner.data, offset as usize, num as u32) {
                    bad += 1;
                }
            }
        }
        bad * 4 <= checked
    }

    /// True if the way from the catalog to the first page is not broken (an
    /// encrypted file is not looked into: it cannot be read yet).
    fn has_first_page(&self) -> bool {
        if self.inner.trailer.contains(b"Encrypt") {
            return true;
        }
        let mut node = self.dict_get(&self.catalog(), b"Pages");
        for _ in 0..64 {
            let Some(d) = node.as_dict() else { return false };
            let kids = self.dict_get(d, b"Kids");
            let Some(first) = kids.as_array().and_then(|k| k.first()) else { return true };
            node = self.resolve(first);
        }
        true
    }

    /// Finds the objects of a damaged file by reading all of it. `root` is the
    /// catalog the file's own trailer names: it goes before other trailers.
    fn repair(buf: Data, version: (u8, u8), root: Option<ObjRef>) -> Result<Document> {
        let (mut table, objstms) = xref::repair_scan(&buf);
        // Register objects in object streams (only where no direct definition exists).
        let tmp = Document::build(buf.clone(), XrefTable { entries: table.entries.clone(), trailer: Dict::new(), repaired: true }, version, true);
        for stm in objstms {
            if let Some(os) = tmp.load_objstm(stm) {
                for (idx, (num, _)) in os.entries.iter().enumerate() {
                    let n = *num as usize;
                    if n == 0 || n >= xref::MAX_OBJECTS {
                        continue;
                    }
                    if n >= table.entries.len() {
                        table.entries.resize(n + 1, None);
                    }
                    if table.entries[n].is_none() {
                        table.entries[n] = Some(XrefEntry::InStream { stm, idx: idx as u32 });
                    }
                }
            }
        }
        let mut doc = Document::build(buf, table, version, true);
        if let Some(r) = root.filter(|r| doc.get(*r).as_dict().is_some_and(|d| d.contains(b"Pages"))) {
            Arc::get_mut(&mut doc.inner).expect("unique").trailer.set(b"Root", Object::Ref(r));
        }
        // Find a catalog if the trailer lacks /Root.
        let root_ok = doc.inner.trailer.get(b"Root").and_then(|o| o.as_ref()).map(|r| doc.get(r)).map(|o| o.as_dict().is_some()).unwrap_or(false);
        if !root_ok {
            let mut found = None;
            for num in 1..doc.inner.entries.len() as u32 {
                if doc.entry(num).is_none() {
                    continue;
                }
                let o = doc.get(ObjRef::new(num, 0));
                if let Some(d) = o.as_dict() {
                    if d.is_type(b"Catalog") || (d.contains(b"Pages") && !d.contains(b"Type")) {
                        found = Some(num);
                        if d.is_type(b"Catalog") {
                            break;
                        }
                    }
                }
            }
            let Some(num) = found else {
                return Err(Error::Syntax("no catalog found".into()));
            };
            let mut trailer = doc.inner.trailer.clone();
            trailer.set(b"Root", Object::Ref(ObjRef::new(num, 0)));
            let inner = Arc::get_mut(&mut doc.inner).expect("unique");
            inner.trailer = trailer;
            for c in inner.cache.iter_mut() {
                *c = OnceLock::new();
            }
        }
        Ok(doc)
    }

    fn read_security(&self) -> Option<(EncryptDict, HashMap<Vec<u8>, CryptMethod>)> {
        let enc = self.resolve_raw(self.inner.trailer.get(b"Encrypt")?);
        let ed = enc.as_dict()?;
        let id0 = match self.inner.trailer.get(b"ID") {
            Some(o) => self.resolve_raw(o).as_array().and_then(|a| a.first().and_then(|x| x.as_string().map(|s| s.to_vec()))),
            None => None,
        }
        .unwrap_or_default();
        let get_str = |k: &[u8]| ed.get(k).map(|o| self.resolve_raw(o)).and_then(|o| o.as_string().map(|s| s.to_vec()));
        let v = ed.get_int(b"V").unwrap_or(0) as i32;
        let r = ed.get_int(b"R").unwrap_or(2) as i32;
        let mut filters = HashMap::new();
        let method_of = |name: &[u8], cf: Option<&Dict>| -> CryptMethod {
            if name == b"Identity" {
                return CryptMethod::None;
            }
            let Some(cf) = cf else { return CryptMethod::Rc4 };
            let Some(f) = cf.get(name).map(|o| self.resolve_raw(o)) else { return CryptMethod::Rc4 };
            let Some(fd) = f.as_dict() else { return CryptMethod::Rc4 };
            match fd.get_name(b"CFM") {
                Some(b"AESV2") => CryptMethod::AesV2,
                Some(b"AESV3") => CryptMethod::AesV3,
                Some(b"None") => CryptMethod::None,
                _ => CryptMethod::Rc4,
            }
        };
        let cf_obj = ed.get(b"CF").map(|o| self.resolve_raw(o));
        let cf = cf_obj.as_ref().and_then(|o| o.as_dict());
        let (stm, strm) = if v >= 4 {
            let s = ed.get_name(b"StmF").unwrap_or(b"Identity");
            let t = ed.get_name(b"StrF").unwrap_or(b"Identity");
            if let Some(cf) = cf {
                for (k, _) in cf.iter() {
                    filters.insert(k.as_bytes().to_vec(), method_of(k.as_bytes(), Some(cf)));
                }
            }
            (method_of(s, cf), method_of(t, cf))
        } else {
            (CryptMethod::Rc4, CryptMethod::Rc4)
        };
        let mut length_bits = ed.get_int(b"Length").unwrap_or(40) as u32;
        if v >= 4 {
            if let Some(cf) = cf {
                if let Some(sf) = cf.get(ed.get_name(b"StmF").unwrap_or(b"StdCF")).and_then(|o| o.as_dict()) {
                    if let Some(l) = sf.get_int(b"Length") {
                        // Some writers give bytes, others bits.
                        length_bits = if l <= 32 { (l * 8) as u32 } else { l as u32 };
                    }
                }
            }
        }
        if v == 5 || stm == CryptMethod::AesV3 {
            length_bits = 256;
        }
        let d = EncryptDict {
            filter_standard: ed.get_name(b"Filter").map(|f| f == b"Standard").unwrap_or(true),
            v,
            r,
            length_bits,
            o: get_str(b"O").unwrap_or_default(),
            u: get_str(b"U").unwrap_or_default(),
            oe: get_str(b"OE"),
            ue: get_str(b"UE"),
            perms: get_str(b"Perms"),
            p: ed.get_int(b"P").unwrap_or(-1) as i32,
            encrypt_metadata: ed.get_bool(b"EncryptMetadata").unwrap_or(true),
            id0,
            stream_method: stm,
            string_method: strm,
        };
        Some((d, filters))
    }

    fn try_password_internal(&self, d: &EncryptDict, pw: &[u8], filters: HashMap<Vec<u8>, CryptMethod>) -> bool {
        match security::authenticate(d, pw) {
            Some(auth) => {
                let st = CryptState {
                    file_key: auth.file_key,
                    stream_method: d.stream_method,
                    string_method: d.string_method,
                    encrypt_metadata: d.encrypt_metadata,
                    filters,
                    owner: auth.owner,
                    permissions: d.p,
                };
                *self.inner.crypt.write().unwrap() = Some(Arc::new(st));
                true
            }
            None => false,
        }
    }

    /// True if the document is encrypted and no valid password has been given yet.
    pub fn needs_password(&self) -> bool {
        self.inner.encrypt.is_some() && self.inner.crypt.read().unwrap().is_none()
    }

    /// True if the pages cannot be read without a password. A file that only
    /// encrypts its attachments (/StmF and /StrF are Identity) shows its pages
    /// to anyone.
    pub fn pages_need_password(&self) -> bool {
        let plain = |e: &EncryptDict| e.stream_method == CryptMethod::None && e.string_method == CryptMethod::None;
        self.needs_password() && !self.inner.encrypt.as_ref().is_some_and(plain)
    }

    pub fn is_encrypted(&self) -> bool {
        self.inner.encrypt.is_some()
    }

    /// Tries a password; returns true on success.
    pub fn authenticate(&self, password: &str) -> bool {
        let Some(d) = self.inner.encrypt.clone() else { return true };
        if !self.needs_password() {
            return true;
        }
        let filters = self.collect_crypt_filters();
        let old = super::protect::legacy(password);
        self.try_password_internal(&d, password.as_bytes(), filters.clone()) || old != password.as_bytes() && self.try_password_internal(&d, &old, filters)
    }

    fn collect_crypt_filters(&self) -> HashMap<Vec<u8>, CryptMethod> {
        let mut filters = HashMap::new();
        if let Some(enc) = self.inner.trailer.get(b"Encrypt").map(|o| self.resolve_raw(o)) {
            if let Some(cf) = enc.as_dict().and_then(|d| d.get(b"CF")).map(|o| self.resolve_raw(o)) {
                if let Some(cf) = cf.as_dict() {
                    for (k, v) in cf.iter() {
                        let m = match self.resolve_raw(v).as_dict().and_then(|d| d.get_name(b"CFM").map(|x| x.to_vec())) {
                            Some(x) if x == b"AESV2" => CryptMethod::AesV2,
                            Some(x) if x == b"AESV3" => CryptMethod::AesV3,
                            Some(x) if x == b"None" => CryptMethod::None,
                            _ => CryptMethod::Rc4,
                        };
                        filters.insert(k.as_bytes().to_vec(), m);
                    }
                }
            }
        }
        filters
    }

    /// Owner-level access granted (or not encrypted).
    pub fn is_owner(&self) -> bool {
        match &*self.inner.crypt.read().unwrap() {
            Some(c) => c.owner,
            None => self.inner.encrypt.is_none(),
        }
    }

    pub fn permissions(&self) -> i32 {
        match &*self.inner.crypt.read().unwrap() {
            Some(c) => c.permissions,
            None => -1,
        }
    }

    // ------------------------------------------------------------------
    // Object access

    /// Shared resource caches (fonts, images, glyphs) of this document.
    #[doc(hidden)]
    pub fn caches(&self) -> &crate::render::cache::DocCaches {
        &self.inner.resources
    }

    pub fn version(&self) -> (u8, u8) {
        self.inner.version
    }

    pub fn was_repaired(&self) -> bool {
        self.inner.repaired
    }

    pub fn trailer(&self) -> &Dict {
        &self.inner.trailer
    }

    pub fn data(&self) -> &[u8] {
        &self.inner.data
    }

    /// Generation number of object `num` (0 when unknown or compressed).
    pub fn generation(&self, num: u32) -> u16 {
        match self.entry(num) {
            Some(XrefEntry::InFile { gen, .. }) => gen,
            _ => 0,
        }
    }

    /// Key and methods for encrypting objects written back into this file
    /// (`None` when the file is unencrypted).
    pub(crate) fn write_crypt(&self) -> Option<WriteCrypt> {
        let cs = self.inner.crypt.read().unwrap();
        let cs = cs.as_ref()?;
        let enc = self.inner.trailer.get(b"Encrypt").and_then(|o| o.as_ref());
        Some(WriteCrypt {
            file_key: cs.file_key.clone(),
            stream_method: cs.stream_method,
            string_method: cs.string_method,
            encrypt_metadata: cs.encrypt_metadata,
            encrypt_dict: enc,
        })
    }

    /// Decodes the streams that hold other objects, on all cores: all of
    /// them are needed soon.
    pub(super) fn load_all_object_streams(&self) {
        let mut list: Vec<u32> = self.inner.entries.iter().flatten().filter_map(|e| if let XrefEntry::InStream { stm, .. } = e { Some(*stm) } else { None }).collect();
        list.sort_unstable();
        list.dedup();
        crate::codec::par_map(&list, |s| drop(self.load_objstm(*s)));
    }

    /// Notes that something could not be read.
    pub(crate) fn warn(&self, what: String) {
        let mut w = self.inner.resources.warnings.lock().unwrap_or_else(|e| e.into_inner());
        if w.len() < 100 && !w.contains(&what) {
            w.push(what);
        }
    }

    /// What could not be read so far: filters that are not known, fonts that
    /// are missing and the like.
    pub fn warnings(&self) -> Vec<String> {
        self.inner.resources.warnings.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Where an object is, if the file has it.
    pub fn entry(&self, num: u32) -> Option<XrefEntry> {
        self.inner.entries.get(num as usize).copied().flatten()
    }

    pub fn object_count(&self) -> usize {
        self.inner.entries.len()
    }

    /// Fetches indirect object `r` (`Null` if missing).
    pub fn get(&self, r: ObjRef) -> Object {
        let num = r.num as usize;
        let Some(cell) = self.inner.cache.get(num) else {
            return Object::Null;
        };
        if let Some(o) = cell.get() {
            return o.clone();
        }
        let depth = RESOLVE_DEPTH.with(|d| {
            let v = d.get();
            d.set(v + 1);
            v
        });
        let obj = if depth > 64 { Object::Null } else { self.load_object(r.num) };
        RESOLVE_DEPTH.with(|d| d.set(d.get() - 1));
        if depth > 64 {
            return Object::Null;
        }
        // Do not cache objects loaded before the decryption key is known.
        if self.inner.encrypt.is_some() && self.inner.crypt.read().unwrap().is_none() {
            return obj;
        }
        let _ = cell.set(obj.clone());
        obj
    }

    /// Resolves a reference (once; arrays/dicts stay shallow).
    #[inline]
    pub fn resolve(&self, o: &Object) -> Object {
        match o {
            Object::Ref(r) => {
                let mut v = self.get(*r);
                // Chains of references are rare but legal.
                let mut n = 0;
                while let Object::Ref(r2) = v {
                    n += 1;
                    if n > 16 {
                        return Object::Null;
                    }
                    v = self.get(r2);
                }
                v
            }
            _ => o.clone(),
        }
    }

    /// Like `resolve` but never decrypts / caches (used for security setup).
    fn resolve_raw(&self, o: &Object) -> Object {
        match o {
            Object::Ref(r) => self.load_object_nodecrypt(r.num),
            _ => o.clone(),
        }
    }

    /// Resolves `dict[key]`.
    #[inline]
    pub fn dict_get(&self, d: &Dict, key: &[u8]) -> Object {
        match d.get(key) {
            Some(o) => self.resolve(o),
            None => Object::Null,
        }
    }

    pub fn dict_get_f32(&self, d: &Dict, key: &[u8]) -> Option<f32> {
        self.dict_get(d, key).as_f32()
    }

    pub fn dict_get_int(&self, d: &Dict, key: &[u8]) -> Option<i64> {
        self.dict_get(d, key).as_int()
    }

    fn load_object(&self, num: u32) -> Object {
        let obj = self.load_object_nodecrypt(num);
        // Decrypt strings in directly stored objects.
        if let Some(XrefEntry::InFile { gen, .. }) = self.entry(num) {
            if let Some(cs) = self.inner.crypt.read().unwrap().as_ref() {
                if cs.string_method != CryptMethod::None {
                    let key = security::object_key(&cs.file_key, cs.string_method, num, gen);
                    // The encryption dictionary itself is never encrypted.
                    let enc_ref = self.inner.trailer.get(b"Encrypt").and_then(|o| o.as_ref());
                    if enc_ref.map(|r| r.num) != Some(num) {
                        return decrypt_strings(&obj, cs.string_method, &key, 0);
                    }
                }
            }
        }
        obj
    }

    fn load_object_nodecrypt(&self, num: u32) -> Object {
        match self.entry(num) {
            Some(XrefEntry::InFile { offset, .. }) => {
                let data = &self.inner.data;
                let res = parse_indirect(data, offset as usize, &|r| {
                    if r.num == num {
                        return None;
                    }
                    self.get(r).as_int()
                });
                match res {
                    Ok(io) if io.id.num == num => io.obj,
                    _ => {
                        // Offset wrong: look for "num gen obj" nearby by scanning.
                        self.find_object_by_scan(num).unwrap_or(Object::Null)
                    }
                }
            }
            Some(XrefEntry::InStream { stm, idx }) => {
                let Some(os) = self.load_objstm(stm) else { return Object::Null };
                let pos = match os.entries.get(idx as usize) {
                    Some(&(n, off)) if n == num => Some(off),
                    _ => os.entries.iter().find(|(n, _)| *n == num).map(|&(_, off)| off),
                };
                let Some(off) = pos else { return Object::Null };
                let mut lex = Lexer::at(&os.data, off);
                parse_object(&mut lex).unwrap_or(Object::Null)
            }
            _ => Object::Null,
        }
    }

    fn find_object_by_scan(&self, num: u32) -> Option<Object> {
        let data = &self.inner.data;
        let pat = format!("{} 0 obj", num);
        let mut from = 0;
        let mut last = None;
        while let Some(p) = find_bytes(data, pat.as_bytes(), from) {
            if p == 0 || !data[p - 1].is_ascii_digit() {
                last = Some(p);
            }
            from = p + 1;
        }
        let p = last?;
        parse_indirect(data, p, &|r| if r.num == num { None } else { self.get(r).as_int() }).ok().map(|io| io.obj)
    }

    fn load_objstm(&self, stm: u32) -> Option<Arc<ObjStm>> {
        if let Some(os) = self.inner.objstm_cache.lock().unwrap().get(&stm) {
            return Some(os.clone());
        }
        let obj = self.get(ObjRef::new(stm, 0));
        let s = obj.as_stream()?;
        let n = self.dict_get_int(&s.dict, b"N").unwrap_or(0).clamp(0, 1 << 20) as usize;
        let first = self.dict_get_int(&s.dict, b"First").unwrap_or(0).max(0) as usize;
        let data = self.decode_stream(s).ok()?;
        let mut entries = Vec::with_capacity(n);
        let mut lex = Lexer::new(&data);
        for _ in 0..n {
            let (Token::Int(num), Token::Int(off)) = (lex.next_token(), lex.next_token()) else { break };
            if num < 0 || off < 0 {
                break;
            }
            entries.push((num as u32, first + off as usize));
        }
        let os = Arc::new(ObjStm { data: Arc::from(data), entries });
        self.inner.objstm_cache.lock().unwrap().insert(stm, os.clone());
        Some(os)
    }

    // ------------------------------------------------------------------
    // Streams

    /// Returns the raw stream bytes after decryption (filters not applied).
    pub fn stream_raw_decrypted(&self, s: &Stream) -> Vec<u8> {
        let raw = s.raw.as_slice();
        if let (Some(id), Some(cs)) = (s.id, self.inner.crypt.read().unwrap().as_ref()) {
            let mut method = cs.stream_method;
            // Explicit /Crypt filter overrides.
            if let Some(name) = crypt_filter_name(self, &s.dict) {
                method = if name == b"Identity" { CryptMethod::None } else { cs.filters.get(&name).copied().unwrap_or(method) };
            }
            if s.dict.is_type(b"XRef") {
                method = CryptMethod::None;
            }
            if !cs.encrypt_metadata && s.dict.is_type(b"Metadata") {
                method = CryptMethod::None;
            }
            if method != CryptMethod::None {
                let key = security::object_key(&cs.file_key, method, id.num, id.gen);
                return security::decrypt_data(method, &key, raw);
            }
        }
        raw.to_vec()
    }

    /// Fully decodes a stream (all filters).
    pub fn decode_stream(&self, s: &Stream) -> Result<Vec<u8>> {
        let (data, img) = super::stream::decode(self, s, false)?;
        match img {
            None => Ok(data),
            Some(_) => Ok(data),
        }
    }

    /// Resolve a stream object by reference and decode it.
    pub fn stream_data(&self, o: &Object) -> Option<Vec<u8>> {
        let o = self.resolve(o);
        let s = o.as_stream()?;
        self.decode_stream(s).ok()
    }

    // ------------------------------------------------------------------
    // Catalog & pages

    pub fn catalog(&self) -> Arc<Dict> {
        match self.inner.trailer.get(b"Root").map(|o| self.resolve(o)) {
            Some(Object::Dict(d)) => d,
            _ => Arc::new(Dict::new()),
        }
    }

    pub fn info(&self) -> Option<Arc<Dict>> {
        match self.inner.trailer.get(b"Info").map(|o| self.resolve(o)) {
            Some(Object::Dict(d)) => Some(d),
            _ => None,
        }
    }

    /// Metadata string from the Info dictionary (decoded text string).
    /// The place that a name stands for, in a link or a bookmark.
    pub fn named_place(&self, name: &Object) -> Option<Object> {
        let place = |o: Object| match self.resolve(&o) {
            Object::Dict(d) => Some(self.dict_get(&d, b"D")),
            o => Some(o).filter(|o| !o.is_null()),
        };
        let cat = self.catalog();
        match name {
            Object::Name(n) => place(self.dict_get(self.dict_get(&cat, b"Dests").as_dict()?, n.as_bytes())),
            Object::String(s) => {
                let mut nodes = vec![self.dict_get(self.dict_get(&cat, b"Names").as_dict()?, b"Dests")];
                let mut left = 1 << 16;
                while let Some(n) = nodes.pop().filter(|_| left > 0) {
                    left -= 1;
                    let Some(n) = n.as_dict() else { continue };
                    // Names are in order, and nodes say from where to where.
                    if let Some([a, b]) = self.dict_get(n, b"Limits").as_array() {
                        if let (Object::String(a), Object::String(b)) = (self.resolve(a), self.resolve(b)) {
                            if s[..] < a[..] || s[..] > b[..] {
                                continue;
                            }
                        }
                    }
                    if let Some(p) = self.dict_get(n, b"Names").as_array().and_then(|v| v.chunks_exact(2).find(|p| matches!(self.resolve(&p[0]), Object::String(k) if k[..] == s[..]))) {
                        return place(p[1].clone());
                    }
                    nodes.extend(self.dict_get(n, b"Kids").as_array().into_iter().flatten().map(|k| self.resolve(k)));
                }
                None
            }
            _ => None,
        }
    }

    pub fn info_string(&self, key: &str) -> Option<String> {
        let info = self.info()?;
        let v = self.dict_get(&info, key.as_bytes());
        v.as_string().map(crate::font::encodings::decode_pdf_text_string)
    }

    fn pages(&self) -> &[PagePlace] {
        self.inner.pages.get_or_init(|| self.page_places())
    }

    /// The pages in their order.
    fn page_places(&self) -> Vec<PagePlace> {
        let mut out = Vec::new();
        let mut visited = std::collections::HashSet::new();
        let root = self.catalog().get(b"Pages").cloned().unwrap_or(Object::Null);
        let mut stack = vec![(root, Arc::new(Inherited::default()))];
        while let Some((node, from)) = stack.pop() {
            let Some(d) = self.node(&node) else { continue };
            let kids = self.dict_get(&d, b"Kids");
            if d.is_type(b"Page") || (kids.as_array().is_none() && !d.is_type(b"Pages")) {
                out.push(PagePlace { at: node.as_ref().map_or(Place::Direct(d), Place::Object), from });
                if out.len() > 1_000_000 {
                    break;
                }
            } else if let Some(kids) = kids.as_array() {
                // A page may be in the tree more than once; a branch only once, so that a loop ends.
                if node.as_ref().is_some_and(|r| !visited.insert(r)) {
                    continue;
                }
                let from = Arc::new(from.with(self, &d));
                stack.extend(kids.iter().rev().map(|k| (k.clone(), from.clone())));
            }
        }
        if out.is_empty() {
            // Broken page tree: collect all /Type /Page objects in file order.
            let from = Arc::new(Inherited::default());
            for num in (1..self.inner.entries.len() as u32).filter(|n| self.entry(*n).is_some()) {
                let r = ObjRef::new(num, 0);
                if self.once(r).as_dict().is_some_and(|d| d.is_type(b"Page")) {
                    out.push(PagePlace { at: Place::Object(r), from: from.clone() });
                }
            }
        }
        out.shrink_to_fit();
        out
    }

    /// An object that is not kept in memory for others who may ask for it.
    fn once(&self, r: ObjRef) -> Object {
        match self.inner.cache.get(r.num as usize).map(|c| c.get()) {
            Some(Some(o)) => o.clone(),
            Some(None) => self.load_object(r.num),
            None => Object::Null,
        }
    }

    /// The dictionary of a node of the page tree.
    fn node(&self, o: &Object) -> Option<Arc<Dict>> {
        match o {
            Object::Ref(r) => match self.once(*r) {
                Object::Ref(_) => self.node(&self.resolve(o)),
                o => self.node(&o),
            },
            Object::Dict(d) => Some(d.clone()),
            Object::Stream(s) => Some(Arc::new(s.dict.clone())),
            _ => None,
        }
    }

    pub fn page_count(&self) -> usize {
        self.pages().len()
    }

    pub fn page_node(&self, index: usize) -> Result<PageNode> {
        let place = self.pages().get(index).ok_or(Error::PageRange(index))?;
        let (id, dict) = match &place.at {
            Place::Object(r) => (Some(*r), self.node(&Object::Ref(*r)).unwrap_or_default()),
            Place::Direct(d) => (None, d.clone()),
        };
        let own = place.from.with(self, &dict);
        Ok(PageNode { id, dict, resources: own.resources, media_box: own.media_box, crop_box: own.crop_box, rotate: own.rotate.unwrap_or(0) })
    }

    /// The object that a page is, if it is one of its own.
    pub fn page_id(&self, index: usize) -> Option<ObjRef> {
        match self.pages().get(index)?.at {
            Place::Object(r) => Some(r),
            Place::Direct(_) => None,
        }
    }

    pub fn page(&self, index: usize) -> Result<crate::pdf::page::Page> {
        Ok(crate::pdf::page::Page::new(self.clone(), index, self.page_node(index)?))
    }

    /// Reads a rectangle array (resolving refs).
    pub fn rect(&self, o: &Object) -> Option<Rect> {
        let o = self.resolve(o);
        let a = o.as_array()?;
        if a.len() < 4 {
            return None;
        }
        let mut v = [0f32; 4];
        for i in 0..4 {
            v[i] = self.resolve(&a[i]).as_f32()?;
        }
        Some(Rect::from_corners(v[0], v[1], v[2], v[3]))
    }
}

fn crypt_filter_name(doc: &Document, d: &Dict) -> Option<Vec<u8>> {
    let f = doc.dict_get(d, b"Filter");
    let is_crypt = match &f {
        Object::Name(n) => n.as_bytes() == b"Crypt",
        Object::Array(a) => a.first().map(|x| x.is_name(b"Crypt")).unwrap_or(false),
        _ => false,
    };
    if !is_crypt {
        return None;
    }
    let p = doc.dict_get(d, b"DecodeParms");
    let pd = match &p {
        Object::Array(a) => a.first().map(|x| doc.resolve(x)),
        o => Some(o.clone()),
    };
    Some(pd.and_then(|p| p.as_dict().and_then(|d| d.get_name(b"Name").map(|n| n.to_vec()))).unwrap_or_else(|| b"Identity".to_vec()))
}

fn decrypt_strings(o: &Object, method: CryptMethod, key: &[u8], depth: u32) -> Object {
    if depth > 64 {
        return o.clone();
    }
    match o {
        Object::String(s) => Object::String(Arc::from(security::decrypt_data(method, key, s))),
        Object::Array(a) => Object::Array(Arc::new(a.iter().map(|x| decrypt_strings(x, method, key, depth + 1)).collect())),
        Object::Dict(d) => {
            let mut nd = Dict::with_capacity(d.len());
            for (k, v) in d.iter() {
                nd.insert(k.clone(), decrypt_strings(v, method, key, depth + 1));
            }
            Object::Dict(Arc::new(nd))
        }
        Object::Stream(s) => {
            let mut nd = Dict::with_capacity(s.dict.len());
            for (k, v) in s.dict.iter() {
                nd.insert(k.clone(), decrypt_strings(v, method, key, depth + 1));
            }
            Object::Stream(Arc::new(Stream { dict: nd, raw: s.raw.clone(), id: s.id }))
        }
        _ => o.clone(),
    }
}

/// Decodes an xref stream (unencrypted, direct filter params only).
fn decode_plain_stream(s: &Stream) -> Option<Vec<u8>> {
    super::stream::decode_direct(s).ok()
}

fn find_header(data: &[u8]) -> (usize, (u8, u8)) {
    let lim = data.len().min(4096);
    match find_bytes(&data[..lim], b"%PDF-", 0) {
        Some(p) => {
            let v = &data[p + 5..(p + 8).min(data.len())];
            let major = v.first().map(|c| c.wrapping_sub(b'0')).filter(|c| *c < 10).unwrap_or(1);
            let minor = v.get(2).map(|c| c.wrapping_sub(b'0')).filter(|c| *c < 10).unwrap_or(4);
            (p, (major, minor))
        }
        None => (0, (1, 4)),
    }
}
