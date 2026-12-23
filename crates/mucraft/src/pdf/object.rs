//! The PDF object model.
//!
//! Objects are immutable and cheap to clone: compound values live behind
//! `Arc`, numbers and references are inline. Common names are interned into
//! a static table so the bulk of dictionary keys never allocate.

use std::fmt;
use std::sync::Arc;

/// Indirect object reference `num gen R`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjRef {
    pub num: u32,
    pub gen: u16,
}

impl ObjRef {
    pub const fn new(num: u32, gen: u16) -> Self {
        ObjRef { num, gen }
    }
}

impl fmt::Debug for ObjRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} R", self.num, self.gen)
    }
}

/// A shared byte slice (sub-range of a larger shared buffer, usually the file).
#[derive(Clone)]
pub struct Bytes {
    buf: Arc<[u8]>,
    start: usize,
    end: usize,
}

impl Bytes {
    pub fn new(buf: Arc<[u8]>, start: usize, end: usize) -> Self {
        let end = end.min(buf.len());
        let start = start.min(end);
        Bytes { buf, start, end }
    }

    pub fn from_vec(v: Vec<u8>) -> Self {
        let len = v.len();
        Bytes { buf: Arc::from(v), start: 0, end: len }
    }

    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        &self.buf[self.start..self.end]
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.end - self.start
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.end == self.start
    }

    /// Absolute offset of this slice within its backing buffer.
    pub fn offset(&self) -> usize {
        self.start
    }
}

impl std::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl fmt::Debug for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Bytes({} bytes @{})", self.len(), self.start)
    }
}

// ---------------------------------------------------------------------------
// Names

/// Common names. Interned names never allocate.
static COMMON_NAMES: &[&[u8]] = &[
    b"A", b"AA", b"AESV2", b"AESV3", b"AIS", b"AP", b"AS", b"ASCII85Decode", b"ASCIIHexDecode", b"Action",
    b"Alternate", b"Annot", b"Annots", b"AntiAlias", b"Array", b"Ascent", b"AvgWidth", b"B", b"BBox", b"BC",
    b"BG", b"BM", b"BPC", b"BS", b"Background", b"BaseEncoding", b"BaseFont", b"BitsPerComponent",
    b"BitsPerCoordinate", b"BitsPerFlag", b"BitsPerSample", b"BlackIs1", b"BlackPoint", b"BleedBox", b"Border",
    b"Bounds", b"C", b"C0", b"C1", b"CA", b"CCF", b"CCITTFaxDecode", b"CF", b"CFM", b"CIDFontType0",
    b"CIDFontType0C", b"CIDFontType2", b"CIDSet", b"CIDSystemInfo", b"CIDToGIDMap", b"CMap", b"CMapName",
    b"CS", b"CalGray", b"CalRGB", b"CapHeight", b"Catalog", b"CharProcs", b"CharSet", b"Color", b"ColorSpace",
    b"ColorTransform", b"Colors", b"Columns", b"Contents", b"Count", b"Coords", b"Crypt", b"CropBox", b"D",
    b"DA", b"DCT", b"DCTDecode", b"DL", b"DP", b"DR", b"DW", b"DW2", b"DamagedRowsBeforeError", b"Decode",
    b"DecodeParms", b"Default", b"DefaultCMYK", b"DefaultGray", b"DefaultRGB", b"Descent", b"DescendantFonts",
    b"Dest", b"Dests", b"DeviceCMYK", b"DeviceGray", b"DeviceN", b"DeviceRGB", b"Differences", b"Domain", b"E",
    b"EarlyChange", b"EmbeddedFile", b"EncodedByteAlign", b"Encoding", b"Encrypt", b"EncryptMetadata",
    b"EndOfBlock", b"EndOfLine", b"Extend", b"ExtGState", b"F", b"FT", b"Fields", b"Filter", b"First",
    b"FirstChar", b"Fl", b"Flags", b"FlateDecode", b"Font", b"FontBBox", b"FontDescriptor", b"FontFamily",
    b"FontFile", b"FontFile2", b"FontFile3", b"FontMatrix", b"FontName", b"FontStretch", b"FontWeight", b"Form",
    b"FormType", b"Function", b"FunctionType", b"Functions", b"G", b"Gamma", b"Group", b"H", b"Height", b"I",
    b"ID", b"IM", b"Identity", b"Identity-H", b"Identity-V", b"Image", b"ImageMask", b"Index", b"Indexed",
    b"Info", b"Intent", b"Interpolate", b"IsMap", b"ItalicAngle", b"JBIG2Decode", b"JBIG2Globals", b"JPXDecode",
    b"JavaScript", b"K", b"Key", b"Kids", b"L", b"LW", b"Lab", b"Lang", b"Last", b"LastChar", b"Leading",
    b"Length", b"Length1", b"Length2", b"Length3", b"Limits", b"Link", b"LZW", b"LZWDecode", b"M", b"MK",
    b"Mask", b"Matrix", b"Matte", b"MaxWidth", b"MediaBox", b"Metadata", b"MissingWidth", b"N", b"Name",
    b"Names", b"Next", b"NM", b"O", b"OC", b"OCG", b"OCGs", b"OCMD", b"OCProperties", b"OE", b"OFF", b"ON",
    b"ObjStm", b"Off", b"Opt", b"Order", b"Ordering", b"Outlines", b"P", b"Page", b"PageLabels", b"PageMode",
    b"Pages", b"PaintType", b"Parent", b"Pattern", b"PatternType", b"Perms", b"Popup", b"Predictor", b"Prev",
    b"Private", b"ProcSet", b"Producer", b"Properties", b"Q", b"R", b"RD", b"RGB", b"RL", b"Range", b"Rect",
    b"Registry", b"Resources", b"Root", b"Rotate", b"Rows", b"RunLengthDecode", b"S", b"SA", b"SM", b"SMask",
    b"SMaskInData", b"Separation", b"Shading", b"ShadingType", b"Size", b"StdCF", b"StemV", b"StmF", b"StrF",
    b"Style", b"Subj", b"Subtype", b"Supplement", b"T", b"TK", b"TR", b"TR2", b"Text", b"Threads", b"TilingType",
    b"Title", b"ToUnicode", b"Transparency", b"TrimBox", b"TrueType", b"Type", b"Type0", b"Type1", b"Type1C",
    b"Type3", b"U", b"UE", b"URI", b"UserUnit", b"V", b"Version", b"W", b"W2", b"WMode", b"WhitePoint",
    b"Widget", b"Width", b"Widths", b"WinAnsiEncoding", b"X", b"XObject", b"XRef", b"XRefStm", b"XStep",
    b"YStep", b"op", b"ca",
];

const SLOTS: usize = 2048;

/// Where a name stands in [`common_names`], or the next free place after it.
fn slot(b: &[u8]) -> usize {
    let n = b.len();
    if n == 0 {
        return 0;
    }
    (b[0] as usize * 37 ^ b[n / 2] as usize * 293 ^ b[n - 1] as usize * 1009 ^ n * 61) % SLOTS
}

/// The names by their [`slot`].
fn common_names() -> &'static [&'static [u8]; SLOTS] {
    use std::sync::OnceLock;
    static TABLE: OnceLock<Box<[&'static [u8]; SLOTS]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = Box::new([&b""[..]; SLOTS]);
        for name in COMMON_NAMES {
            let mut i = slot(name);
            while !t[i].is_empty() && t[i] != *name {
                i = (i + 1) % SLOTS;
            }
            t[i] = name;
        }
        t
    })
}

/// A PDF name (without the leading slash, `#xx` escapes already decoded).
#[derive(Clone)]
pub enum Name {
    Static(&'static [u8]),
    Owned(Arc<[u8]>),
}

impl Name {
    pub fn new(bytes: &[u8]) -> Name {
        let table = common_names();
        let mut i = slot(bytes);
        while !table[i].is_empty() {
            if table[i] == bytes {
                return Name::Static(table[i]);
            }
            i = (i + 1) % SLOTS;
        }
        Name::Owned(Arc::from(bytes))
    }

    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        match self {
            Name::Static(s) => s,
            Name::Owned(s) => s,
        }
    }

    pub fn as_str(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(self.as_bytes())
    }
}

impl PartialEq for Name {
    #[inline]
    fn eq(&self, o: &Name) -> bool {
        self.as_bytes() == o.as_bytes()
    }
}
impl Eq for Name {}

impl std::hash::Hash for Name {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.as_bytes().hash(state)
    }
}

impl PartialEq<[u8]> for Name {
    fn eq(&self, o: &[u8]) -> bool {
        self.as_bytes() == o
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "/{}", self.as_str())
    }
}

// ---------------------------------------------------------------------------
// Objects

#[derive(Clone, Default)]
pub enum Object {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    String(Arc<[u8]>),
    Name(Name),
    Array(Arc<Vec<Object>>),
    Dict(Arc<Dict>),
    Stream(Arc<Stream>),
    Ref(ObjRef),
}

impl Object {
    pub fn name(s: &[u8]) -> Object {
        Object::Name(Name::new(s))
    }

    pub fn string(s: &[u8]) -> Object {
        Object::String(Arc::from(s))
    }

    #[inline]
    pub fn is_null(&self) -> bool {
        matches!(self, Object::Null)
    }

    #[inline]
    pub fn as_int(&self) -> Option<i64> {
        match *self {
            Object::Int(i) => Some(i),
            Object::Real(r) if r.is_finite() => Some(r as i64),
            _ => None,
        }
    }

    #[inline]
    pub fn as_f32(&self) -> Option<f32> {
        match *self {
            Object::Int(i) => Some(i as f32),
            Object::Real(r) => Some(r as f32),
            _ => None,
        }
    }

    #[inline]
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Object::Int(i) => Some(i as f64),
            Object::Real(r) => Some(r),
            _ => None,
        }
    }

    #[inline]
    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Object::Bool(b) => Some(b),
            _ => None,
        }
    }

    #[inline]
    pub fn as_name(&self) -> Option<&[u8]> {
        match self {
            Object::Name(n) => Some(n.as_bytes()),
            _ => None,
        }
    }

    #[inline]
    pub fn is_name(&self, n: &[u8]) -> bool {
        matches!(self, Object::Name(x) if x.as_bytes() == n)
    }

    #[inline]
    pub fn as_string(&self) -> Option<&[u8]> {
        match self {
            Object::String(s) => Some(s),
            _ => None,
        }
    }

    #[inline]
    pub fn as_array(&self) -> Option<&[Object]> {
        match self {
            Object::Array(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    /// Dictionary of a dict or a stream.
    #[inline]
    pub fn as_dict(&self) -> Option<&Dict> {
        match self {
            Object::Dict(d) => Some(d),
            Object::Stream(s) => Some(&s.dict),
            _ => None,
        }
    }

    #[inline]
    pub fn as_dict_arc(&self) -> Option<Arc<Dict>> {
        match self {
            Object::Dict(d) => Some(d.clone()),
            Object::Stream(s) => Some(Arc::new(s.dict.clone())),
            _ => None,
        }
    }

    #[inline]
    pub fn as_stream(&self) -> Option<&Arc<Stream>> {
        match self {
            Object::Stream(s) => Some(s),
            _ => None,
        }
    }

    #[inline]
    pub fn as_ref(&self) -> Option<ObjRef> {
        match *self {
            Object::Ref(r) => Some(r),
            _ => None,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Object::Null => "null",
            Object::Bool(_) => "boolean",
            Object::Int(_) => "integer",
            Object::Real(_) => "real",
            Object::String(_) => "string",
            Object::Name(_) => "name",
            Object::Array(_) => "array",
            Object::Dict(_) => "dictionary",
            Object::Stream(_) => "stream",
            Object::Ref(_) => "reference",
        }
    }

    /// Reads a numeric array of exactly `N` entries (direct objects only).
    pub fn to_f32_array<const N: usize>(&self) -> Option<[f32; N]> {
        let a = self.as_array()?;
        if a.len() < N {
            return None;
        }
        let mut out = [0f32; N];
        for (o, v) in out.iter_mut().zip(a) {
            *o = v.as_f32()?;
        }
        Some(out)
    }
}

impl fmt::Debug for Object {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Object::Null => write!(f, "null"),
            Object::Bool(b) => write!(f, "{b}"),
            Object::Int(i) => write!(f, "{i}"),
            Object::Real(r) => write!(f, "{r}"),
            Object::String(s) => write!(f, "({})", String::from_utf8_lossy(s)),
            Object::Name(n) => write!(f, "{n:?}"),
            Object::Array(a) => f.debug_list().entries(a.iter()).finish(),
            Object::Dict(d) => write!(f, "{d:?}"),
            Object::Stream(s) => write!(f, "{:?} stream[{}]", s.dict, s.raw.len()),
            Object::Ref(r) => write!(f, "{r:?}"),
        }
    }
}

impl From<i64> for Object {
    fn from(v: i64) -> Self {
        Object::Int(v)
    }
}
impl From<f64> for Object {
    fn from(v: f64) -> Self {
        Object::Real(v)
    }
}
impl From<bool> for Object {
    fn from(v: bool) -> Self {
        Object::Bool(v)
    }
}
impl From<Dict> for Object {
    fn from(v: Dict) -> Self {
        Object::Dict(Arc::new(v))
    }
}
impl From<Vec<Object>> for Object {
    fn from(v: Vec<Object>) -> Self {
        Object::Array(Arc::new(v))
    }
}

/// Dictionary: small vector of key/value pairs (PDF dicts are tiny).
#[derive(Clone, Default)]
pub struct Dict {
    entries: Vec<(Name, Object)>,
}

impl Dict {
    pub fn new() -> Self {
        Dict { entries: Vec::new() }
    }

    pub fn with_capacity(n: usize) -> Self {
        Dict { entries: Vec::with_capacity(n) }
    }

    #[inline]
    pub fn get(&self, key: &[u8]) -> Option<&Object> {
        self.entries.iter().find(|(k, _)| k.as_bytes() == key).map(|(_, v)| v)
    }

    /// Like `get` but treats a `null` value as absent.
    #[inline]
    pub fn get_nn(&self, key: &[u8]) -> Option<&Object> {
        match self.get(key) {
            Some(Object::Null) | None => None,
            Some(o) => Some(o),
        }
    }

    /// First present key out of several (e.g. abbreviated inline image keys).
    pub fn get_any(&self, keys: &[&[u8]]) -> Option<&Object> {
        keys.iter().find_map(|k| self.get_nn(k))
    }

    pub fn contains(&self, key: &[u8]) -> bool {
        self.get(key).is_some()
    }

    pub fn insert(&mut self, key: Name, value: Object) {
        if let Some(e) = self.entries.iter_mut().find(|(k, _)| *k == key) {
            e.1 = value;
        } else {
            self.entries.push((key, value));
        }
    }

    pub fn set(&mut self, key: &[u8], value: Object) {
        self.insert(Name::new(key), value)
    }

    pub fn remove(&mut self, key: &[u8]) -> Option<Object> {
        let i = self.entries.iter().position(|(k, _)| k.as_bytes() == key)?;
        Some(self.entries.remove(i).1)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Name, &Object)> {
        self.entries.iter().map(|(k, v)| (k, v))
    }

    // Typed direct-value helpers (no reference resolution).
    pub fn get_int(&self, key: &[u8]) -> Option<i64> {
        self.get(key).and_then(|o| o.as_int())
    }
    pub fn get_f32(&self, key: &[u8]) -> Option<f32> {
        self.get(key).and_then(|o| o.as_f32())
    }
    pub fn get_name(&self, key: &[u8]) -> Option<&[u8]> {
        self.get(key).and_then(|o| o.as_name())
    }
    pub fn get_bool(&self, key: &[u8]) -> Option<bool> {
        self.get(key).and_then(|o| o.as_bool())
    }
    pub fn is_type(&self, t: &[u8]) -> bool {
        self.get_name(b"Type") == Some(t)
    }
}

impl fmt::Debug for Dict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut m = f.debug_map();
        for (k, v) in &self.entries {
            m.entry(k, v);
        }
        m.finish()
    }
}

/// A stream: dictionary plus raw (still encoded, possibly encrypted) data.
#[derive(Clone, Debug)]
pub struct Stream {
    pub dict: Dict,
    pub raw: Bytes,
    /// The indirect object this stream came from (needed for decryption).
    pub id: Option<ObjRef>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_intern() {
        assert!(matches!(Name::new(b"Type"), Name::Static(_)));
        assert!(matches!(Name::new(b"op"), Name::Static(_)));
        assert!(matches!(Name::new(b"Foo"), Name::Owned(_)));
        assert_eq!(Name::new(b"Foo"), Name::new(b"Foo"));
    }

    #[test]
    fn dict_basic() {
        let mut d = Dict::new();
        d.set(b"Type", Object::name(b"Page"));
        d.set(b"Count", Object::Int(3));
        assert!(d.is_type(b"Page"));
        assert_eq!(d.get_int(b"Count"), Some(3));
        d.set(b"Count", Object::Int(4));
        assert_eq!(d.len(), 2);
    }
}
