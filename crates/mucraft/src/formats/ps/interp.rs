//! The machine: stacks, names, execution, errors, and the operators that
//! have nothing to do with pictures.

use super::file::{self, File, Filter};
use super::graphics::{Canvas, State};
use super::object::*;
use super::pdf::Pdf;
use super::text::Fonts;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stop {
    /// An error by its name.
    Error(&'static str),
    Stop,
    Exit,
    Quit,
}

pub type Res<T = ()> = Result<T, Stop>;
pub type Action = fn(&mut Ps) -> Res;

pub const TYPE: Stop = Stop::Error("typecheck");
pub const RANGE: Stop = Stop::Error("rangecheck");
pub const UNDEFINED: Stop = Stop::Error("undefined");

/// What is being executed.
pub enum Frame {
    Proc(Arr, usize),
    File(FileRef),
    Loop(Arr),
    Repeat(i64, Arr),
    For(f64, f64, f64, Arr, bool),
    ForArr(Arr, usize, Arr),
    ForStr(Str, usize, Arr),
    ForDict(Vec<(Key, Obj)>, usize, Arr),
    ForPath(Vec<super::graphics::Seg>, usize, [Arr; 4], super::graphics::M),
    Stopped,
}

enum Undo {
    Dict(Dict, Map, u32),
    Arr(Rc<Held<Vec<Obj>>>, Vec<Obj>, u32),
}

struct Saved {
    undo: usize,
    states: usize,
    state: State,
    dicts: usize,
}

pub enum Token {
    Obj(Obj),
    Open,
    Close,
    End,
}

pub struct Ps {
    pub names: Names,
    pub st: Vec<Obj>,
    /// What an operator took, to give it back when it fails.
    trail: Vec<Obj>,
    guarded: usize,
    pub exec: Vec<Frame>,
    pub dicts: Vec<Dict>,
    pub system: Dict,
    pub user: Dict,
    pub fonts_dict: Dict,
    pub error: Dict,
    pub error_dict: Dict,
    pub resources: HashMap<Name, Dict>,
    pub level: u32,
    undo: Vec<Undo>,
    saves: Vec<Saved>,
    pub gs: State,
    pub states: Vec<State>,
    pub canvas: Vec<Canvas>,
    pub pdf: Pdf,
    pub fonts: Fonts,
    pub page: super::Paper,
    pub steps: u64,
    most_steps: u64,
    /// Bytes of paths written since the last page, and how many may be.
    pub drawn: usize,
    pub most_drawn: usize,
    /// Bytes asked for since the last page or `restore`.
    pub bytes: usize,
    pub depth: u32,
    packing: bool,
    global: bool,
    rand: u32,
    pub ops: Vec<(&'static str, Action)>,
    pub main: Option<FileRef>,
    /// Numbers of names that are asked for again and again.
    pub n: Known,
    made: Made,
}

/// The dictionaries of a program, which may be in themselves: they are
/// emptied at its end, or they would stay for good.
#[derive(Default)]
struct Made(RefCell<Vec<Weak<Held<Map>>>>, Cell<usize>);

impl Made {
    fn dict(&self, level: u32) -> Dict {
        let d = Rc::new(Held { v: RefCell::new(Map::default()), level: Cell::new(level) });
        let mut all = self.0.borrow_mut();
        if all.len() >= self.1.get() {
            all.retain(|w| w.strong_count() > 0);
            self.1.set((all.len() * 2).max(1024));
        }
        all.push(Rc::downgrade(&d));
        d
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        let held: Vec<Map> = self.0.take().iter().filter_map(Weak::upgrade).map(|d| d.v.take()).collect();
        drop(held);
    }
}

macro_rules! known {
    ($($f:ident $t:literal),* $(,)?) => {
        #[derive(Clone, Copy, Default)]
        pub struct Known { $(pub $f: Name),* }
        impl Known {
            fn new(n: &mut Names) -> Known { Known { $($f: n.get($t.as_bytes())),* } }
        }
    };
}

known! {
    font_type "FontType", font_matrix "FontMatrix", font_name "FontName", encoding "Encoding", char_strings "CharStrings", private "Private", subrs "Subrs",
    fid "FID", sfnts "sfnts", notdef ".notdef", build_char "BuildChar", build_glyph "BuildGlyph", fmap_type "FMapType", fdep "FDepVector", cmap "CMap",
    metrics "Metrics", len_iv "lenIV", glyph_dir "GlyphDirectory", cid_type "CIDFontType", cid_name "CIDFontName", cid_map "CIDMap", cid_count "CIDCount",
    width "Width", height "Height", bits "BitsPerComponent", decode "Decode", matrix "ImageMatrix", source "DataSource", multiple "MultipleDataSources", interpolate "Interpolate",
    image_type "ImageType", data_dict "DataDict", mask_dict "MaskDict", mask_color "MaskColor", interleave "InterleaveType",
    pattern_type "PatternType", paint_type "PaintType", tiling "TilingType", bbox "BBox", xstep "XStep", ystep "YStep", paint_proc "PaintProc", shading "Shading", made ".Pattern",
    page_size "PageSize", new_error "newerror", error_name "errorname", cff ".CFF", wmode "WMode", esc "EscChar", subs "SubsVector", gray "DeviceGray",
}

/// Steps that a page may take; the most for programs that end by themselves.
pub static MOST_STEPS: AtomicU64 = AtomicU64::new(100_000_000);
/// Bytes that it may ask for.
const MOST_BYTES: usize = 1 << 30;

impl Ps {
    pub fn new(ops: Vec<(&'static str, Action)>) -> Ps {
        let mut names = Names::default();
        let n = Known::new(&mut names);
        let made = Made::default();
        let dict = || made.dict(0);
        let (status, internal) = (dict(), dict());
        let system = dict();
        for (i, o) in ops.iter().enumerate() {
            let k = names.get(o.0.as_bytes());
            system.v.borrow_mut().put(Key::Name(k), Obj { v: Val::Op(i as u16), x: true });
        }
        let (user, fonts_dict, error, error_dict) = (dict(), dict(), dict(), dict());
        let mut s = Ps {
            names,
            st: Vec::new(),
            trail: Vec::new(),
            guarded: 0,
            exec: Vec::new(),
            dicts: vec![system.clone(), dict(), user.clone()],
            system,
            user,
            fonts_dict,
            error,
            error_dict,
            resources: HashMap::new(),
            level: 0,
            undo: Vec::new(),
            saves: Vec::new(),
            gs: State::default(),
            states: Vec::new(),
            canvas: vec![Canvas::default()],
            pdf: Pdf::default(),
            fonts: Fonts::default(),
            page: super::Paper::default(),
            steps: 0,
            most_steps: MOST_STEPS.load(Relaxed),
            drawn: 0,
            most_drawn: 0,
            bytes: 0,
            depth: 0,
            packing: false,
            global: false,
            rand: 1,
            ops,
            main: None,
            n,
            made,
        };
        let values = [
            ("systemdict", Val::Dict(s.system.clone())),
            ("userdict", Val::Dict(s.user.clone())),
            ("globaldict", Val::Dict(s.dicts[1].clone())),
            ("shareddict", Val::Dict(s.dicts[1].clone())),
            ("statusdict", Val::Dict(status)),
            ("errordict", Val::Dict(s.error_dict.clone())),
            ("$error", Val::Dict(s.error.clone())),
            ("FontDirectory", Val::Dict(s.fonts_dict.clone())),
            ("SharedFontDirectory", Val::Dict(s.fonts_dict.clone())),
            ("internaldict ", Val::Dict(internal)),
            ("true", Val::Bool(true)),
            ("false", Val::Bool(false)),
            ("null", Val::Null),
            ("languagelevel", Val::Int(3)),
            ("revision", Val::Int(1)),
            ("serialnumber", Val::Int(0)),
        ];
        for (k, v) in values {
            s.define_system(k, Obj::lit(v));
        }
        let v = s.string(b"3018");
        s.define_system("version", v);
        let v = s.string(b"MuCraft");
        s.define_system("product", v);
        let status = s.system_dict("statusdict");
        for (k, v) in [("product", s.string(b"MuCraft")), ("version", s.string(b"3018")), ("revision", Obj::int(1)), ("jobname", s.string(b"")), ("pagecount", Obj::int(0)), ("manualfeed", Obj::bool(false)), ("waittimeout", Obj::int(0)), ("jobtimeout", Obj::int(0))] {
            let k = s.names.get(k.as_bytes());
            status.v.borrow_mut().put(Key::Name(k), v);
        }
        for (k, enc) in [("StandardEncoding", &b"StandardEncoding"[..]), ("ISOLatin1Encoding", b"WinAnsiEncoding"), ("SymbolEncoding", b"SymbolEncoding")] {
            let t = crate::font::encodings::by_name(enc).unwrap();
            let v: Vec<Obj> = (0..256).map(|i| {
                let t = match (k, i) {
                    // Where the two differ.
                    ("ISOLatin1Encoding", 0x80..=0x8F | 0x99 | 0x9C) => None,
                    ("ISOLatin1Encoding", 0x2D) => Some("minus"),
                    ("ISOLatin1Encoding", 0x60) => Some("quoteleft"),
                    ("ISOLatin1Encoding", 0x27) => Some("quoteright"),
                    ("ISOLatin1Encoding", 0x90..=0x9F) => ["dotlessi", "grave", "acute", "circumflex", "tilde", "macron", "breve", "dotaccent", "dieresis", "", "ring", "cedilla", "", "hungarumlaut", "ogonek", "caron"].get(i - 0x90).copied().filter(|n| !n.is_empty()),
                    _ => t[i],
                };
                Obj::name(s.names.get(t.unwrap_or(".notdef").as_bytes()))
            }).collect();
            s.define_system(k, Obj::lit(Val::Arr(View::new(v, 0))));
        }
        s
    }

    pub fn define_system(&mut self, k: &str, v: Obj) {
        let k = self.names.get(k.as_bytes());
        self.system.v.borrow_mut().put(Key::Name(k), v);
    }

    pub fn system_dict(&mut self, k: &str) -> Dict {
        let k = self.names.get(k.as_bytes());
        match self.system.v.borrow().get(Key::Name(k)).map(|o| o.v.clone()) {
            Some(Val::Dict(d)) => d,
            _ => self.user.clone(),
        }
    }

    // --- making things ---

    pub fn string(&self, b: &[u8]) -> Obj {
        Obj::lit(Val::Str(View::new(b.to_vec(), self.level)))
    }
    pub fn array(&self, v: Vec<Obj>) -> Obj {
        Obj::lit(Val::Arr(View::new(v, self.level)))
    }
    pub fn nums(&self, v: &[f64]) -> Obj {
        self.array(v.iter().map(|v| Obj::real(*v)).collect())
    }
    pub fn dict(&self) -> Dict {
        self.made.dict(self.level)
    }
    pub fn name(&mut self, n: &str) -> Name {
        self.names.get(n.as_bytes())
    }

    // --- the operand stack ---

    pub fn push(&mut self, o: Obj) -> Res {
        if self.st.len() > 1_000_000 {
            return Err(Stop::Error("stackoverflow"));
        }
        self.st.push(o);
        Ok(())
    }
    pub fn pop(&mut self) -> Res<Obj> {
        let o = self.st.pop().ok_or(Stop::Error("stackunderflow"))?;
        if self.guarded > 0 {
            self.trail.push(o.clone());
        }
        Ok(o)
    }
    pub fn pop_num(&mut self) -> Res<f64> {
        self.pop()?.num().ok_or(TYPE)
    }
    pub fn pop_int(&mut self) -> Res<i64> {
        match self.pop()?.v {
            Val::Int(v) => Ok(v),
            Val::Real(v) if v.fract() == 0.0 && v.abs() < 1e15 => Ok(v as i64),
            _ => Err(TYPE),
        }
    }
    pub fn pop_bool(&mut self) -> Res<bool> {
        if let Val::Bool(b) = self.pop()?.v { Ok(b) } else { Err(TYPE) }
    }
    pub fn pop_dict(&mut self) -> Res<Dict> {
        if let Val::Dict(b) = self.pop()?.v { Ok(b) } else { Err(TYPE) }
    }
    pub fn pop_str(&mut self) -> Res<Str> {
        if let Val::Str(b) = self.pop()?.v { Ok(b) } else { Err(TYPE) }
    }
    pub fn pop_arr(&mut self) -> Res<Arr> {
        if let Val::Arr(b) = self.pop()?.v { Ok(b) } else { Err(TYPE) }
    }
    pub fn pop_name(&mut self) -> Res<Name> {
        match self.pop()?.v {
            Val::Name(n) => Ok(n),
            Val::Str(s) => Ok(self.names.get(&s.to_vec())),
            _ => Err(TYPE),
        }
    }
    /// A procedure; an operator counts as one that has only that.
    pub fn pop_proc(&mut self) -> Res<Arr> {
        let o = self.pop()?;
        match o.v {
            Val::Arr(a) => Ok(a),
            _ if o.x => Ok(View::new(vec![o], self.level)),
            _ => Err(TYPE),
        }
    }
    pub fn pop_nums<const N: usize>(&mut self) -> Res<[f64; N]> {
        let mut v = [0.0; N];
        for x in v.iter_mut().rev() {
            *x = self.pop_num()?;
        }
        Ok(v)
    }
    pub fn pop_file(&mut self) -> Res<FileRef> {
        if let Val::File(b) = self.pop()?.v { Ok(b) } else { Err(TYPE) }
    }

    // --- dictionaries and arrays, with what save needs ---

    pub fn key(&mut self, o: &Obj) -> Res<Key> {
        Ok(match &o.v {
            Val::Name(n) => Key::Name(*n),
            Val::Str(s) => Key::Name(self.names.get(&s.to_vec())),
            Val::Int(i) => Key::Int(*i),
            Val::Real(v) if v.fract() == 0.0 && v.abs() < 1e15 => Key::Int(*v as i64),
            Val::Real(v) => Key::Real(v.to_bits()),
            Val::Bool(b) => Key::Bool(*b),
            Val::Null => return Err(TYPE),
            Val::Op(i) => Key::Other(*i as usize + 1),
            _ => Key::Other(o.place()),
        })
    }

    pub fn put(&mut self, d: &Dict, k: Key, v: Obj) {
        if d.level.get() < self.level {
            let old = d.v.borrow().clone();
            self.bytes += old.len() * 32;
            self.undo.push(Undo::Dict(d.clone(), old, d.level.get()));
            d.level.set(self.level);
        }
        let mut m = d.v.borrow_mut();
        if m.get(k).is_none() {
            self.bytes += 64;
        }
        m.put(k, v);
    }

    pub fn put_name(&mut self, d: &Dict, k: &str, v: Obj) {
        let k = self.names.get(k.as_bytes());
        self.put(d, Key::Name(k), v);
    }

    pub fn get(d: &Dict, k: Name) -> Option<Obj> {
        d.v.borrow().get(Key::Name(k)).cloned()
    }

    pub fn look(&self, k: Key) -> Option<Obj> {
        self.dicts.iter().rev().find_map(|d| d.v.borrow().get(k).cloned())
    }

    // --- execution ---

    /// Executes an object on top of what is running, to its end.
    pub fn call(&mut self, o: &Obj) -> Res {
        if self.depth > 60 {
            return Err(Stop::Error("execstackoverflow"));
        }
        self.depth += 1;
        let base = self.exec.len();
        let trail = std::mem::take(&mut self.trail);
        let r = self.start(o.clone(), true).and_then(|_| self.run(base));
        self.trail = trail;
        self.depth -= 1;
        r
    }

    pub fn call_proc(&mut self, a: &Arr) -> Res {
        self.call(&Obj { v: Val::Arr(a.clone()), x: true })
    }

    /// Runs until no more than `base` things are being executed.
    pub fn run(&mut self, base: usize) -> Res {
        while self.exec.len() > base {
            let Err(e) = self.step() else { continue };
            let e = match e {
                Stop::Quit => {
                    self.exec.truncate(base);
                    return Err(e);
                }
                Stop::Exit => {
                    // Out of the innermost loop.
                    let mut found = false;
                    while self.exec.len() > base {
                        match self.exec.last() {
                            Some(Frame::Stopped) => break,
                            Some(Frame::Loop(_) | Frame::Repeat(..) | Frame::For(..) | Frame::ForArr(..) | Frame::ForStr(..) | Frame::ForDict(..) | Frame::ForPath(..)) => {
                                self.exec.pop();
                                found = true;
                                break;
                            }
                            _ => drop(self.exec.pop()),
                        }
                    }
                    if found {
                        continue;
                    }
                    if self.exec.len() <= base {
                        return Err(Stop::Exit);
                    }
                    Stop::Error("invalidexit")
                }
                e => e,
            };
            if let Stop::Error(name) = e {
                while let Some(o) = self.trail.pop() {
                    self.st.push(o);
                }
                let k = self.names.get(name.as_bytes());
                let error = self.error.clone();
                self.put(&error, Key::Name(self.n.new_error), Obj::bool(true));
                self.put(&error, Key::Name(self.n.error_name), Obj::name(k));
                // The program may deal with errors its own way.
                if let Some(h) = Ps::get(&self.error_dict, k).filter(|h| h.is_proc()) {
                    let _ = self.push(Obj::name(k));
                    if self.start(h, true).is_ok() {
                        continue;
                    }
                }
            }
            // Back to where `stopped` waits.
            while self.exec.len() > base && !matches!(self.exec.last(), Some(Frame::Stopped)) {
                self.exec.pop();
            }
            if self.exec.len() <= base {
                return Err(Stop::Stop);
            }
            self.exec.pop();
            self.guarded = self.guarded.saturating_sub(1);
            self.push(Obj::bool(true))?;
        }
        Ok(())
    }

    fn step(&mut self) -> Res {
        self.steps += 1;
        if self.steps % 4096 == 0 {
            crate::util::stop::now();
        }
        if self.steps > self.most_steps || self.bytes > MOST_BYTES || self.drawn > self.most_drawn {
            return Err(Stop::Quit);
        }
        match self.exec.last_mut().unwrap() {
            Frame::Proc(a, i) => {
                let Some(o) = a.get(*i) else {
                    self.exec.pop();
                    return Ok(());
                };
                *i += 1;
                if *i >= a.len {
                    self.exec.pop();
                }
                self.start(o, false)
            }
            Frame::File(f) => {
                let f = f.clone();
                match self.token(&f)? {
                    Token::Obj(o) => self.start(o, false),
                    Token::Open => {
                        let p = self.procedure(&f)?;
                        self.push(p)
                    }
                    Token::Close => Err(Stop::Error("syntaxerror")),
                    Token::End => {
                        f.sync();
                        self.exec.pop();
                        Ok(())
                    }
                }
            }
            Frame::Loop(p) => {
                let p = p.clone();
                self.begin(p)
            }
            Frame::Repeat(n, p) => {
                if *n <= 0 {
                    self.exec.pop();
                    return Ok(());
                }
                *n -= 1;
                let p = p.clone();
                self.begin(p)
            }
            Frame::For(at, by, to, p, whole) => {
                if if *by >= 0.0 { *at > *to } else { *at < *to } {
                    self.exec.pop();
                    return Ok(());
                }
                let v = if *whole { Obj::int(*at as i64) } else { Obj::real(*at) };
                *at += *by;
                let p = p.clone();
                self.push(v)?;
                self.begin(p)
            }
            Frame::ForArr(a, i, p) => {
                let Some(o) = a.get(*i) else {
                    self.exec.pop();
                    return Ok(());
                };
                *i += 1;
                let p = p.clone();
                self.push(o)?;
                self.begin(p)
            }
            Frame::ForStr(a, i, p) => {
                let Some(o) = a.get(*i) else {
                    self.exec.pop();
                    return Ok(());
                };
                *i += 1;
                let p = p.clone();
                self.push(Obj::int(o as i64))?;
                self.begin(p)
            }
            Frame::ForDict(a, i, p) => {
                let Some((k, o)) = a.get(*i).cloned() else {
                    self.exec.pop();
                    return Ok(());
                };
                *i += 1;
                let p = p.clone();
                let k = unkey(k);
                self.push(k)?;
                self.push(o)?;
                self.begin(p)
            }
            Frame::ForPath(a, i, p, m) => {
                let Some(s) = a.get(*i).cloned() else {
                    self.exec.pop();
                    return Ok(());
                };
                *i += 1;
                use super::graphics::Seg;
                let (q, pts): (usize, Vec<(f64, f64)>) = match s {
                    Seg::Move(a) => (0, vec![a]),
                    Seg::Line(a) => (1, vec![a]),
                    Seg::Curve(a, b, c) => (2, vec![a, b, c]),
                    Seg::Close => (3, Vec::new()),
                };
                let (p, m) = (p[q].clone(), *m);
                for q in pts {
                    let (x, y) = m.at(q);
                    self.push(Obj::real(x))?;
                    self.push(Obj::real(y))?;
                }
                self.begin(p)
            }
            Frame::Stopped => {
                self.exec.pop();
                self.guarded = self.guarded.saturating_sub(1);
                self.push(Obj::bool(false))
            }
        }
    }

    pub fn begin(&mut self, p: Arr) -> Res {
        if self.exec.len() > 20_000 {
            return Err(Stop::Error("execstackoverflow"));
        }
        self.exec.push(Frame::Proc(p, 0));
        Ok(())
    }

    /// Executes an object; procedures only when they are called (`direct`),
    /// not when they are met.
    pub fn start(&mut self, mut o: Obj, mut direct: bool) -> Res {
        for _ in 0..100 {
            if !o.x {
                return self.push(o);
            }
            match o.v {
                Val::Name(n) => {
                    o = self.look(Key::Name(n)).ok_or(UNDEFINED)?;
                    direct = true;
                }
                Val::Op(i) => {
                    self.trail.clear();
                    return self.ops[i as usize].1(self);
                }
                Val::Arr(a) if direct => return self.begin(a),
                Val::Str(s) => {
                    let f = Rc::new(File::new(Rc::from(s.to_vec())));
                    self.exec.push(Frame::File(f));
                    return Ok(());
                }
                Val::File(f) => {
                    self.exec.push(Frame::File(f));
                    return Ok(());
                }
                Val::Null => return Ok(()),
                _ => return self.push(o),
            }
        }
        Err(Stop::Error("execstackoverflow"))
    }

    // --- files ---

    /// Decodes what a filter has to give, if that was not done yet.
    pub fn fill(&mut self, f: &FileRef) -> Res {
        let Some((filter, from)) = f.todo.borrow_mut().take() else { return Ok(()) };
        let (data, below, at): (Rc<[u8]>, Option<FileRef>, usize) = match &from.v {
            Val::File(g) => {
                self.fill(g)?;
                let d = g.data.borrow().clone();
                (d, Some(g.clone()), g.at.get())
            }
            Val::Str(s) => (Rc::from(s.to_vec()), None, 0),
            Val::Arr(p) => {
                // As long as it gives more, or until the data says it ends.
                let mut v: Vec<u8> = Vec::new();
                let mut check = 4096;
                loop {
                    self.call_proc(p)?;
                    let s = self.pop_str()?;
                    if s.len == 0 {
                        break;
                    }
                    v.extend(s.to_vec());
                    if v.len() >= check && !matches!(filter, Filter::Plain) {
                        if file::decode(&filter, &v).2 {
                            break;
                        }
                        check = check * 3 / 2;
                    }
                    if v.len() > 1 << 30 {
                        break;
                    }
                }
                (Rc::from(v), None, 0)
            }
            _ => return Err(Stop::Error("invalidaccess")),
        };
        let d = &data[at.min(data.len())..];
        let (out, used, _) = file::decode(&filter, d);
        let out = if let Filter::Jpeg(_) = filter {
            let raw = &d[..used];
            let o = crate::codec::jpeg::decode(raw, &crate::codec::jpeg::DecodeOptions::default()).map(|j| j.data).unwrap_or_default();
            *f.raw.borrow_mut() = Some(raw.to_vec());
            o
        } else {
            out
        };
        if let Some(g) = below {
            g.at.set(at + used);
        }
        *f.data.borrow_mut() = Rc::from(out);
        Ok(())
    }

    pub fn current_file(&self) -> Option<FileRef> {
        self.exec.iter().rev().find_map(|f| if let Frame::File(f) = f { Some(f.clone()) } else { None })
    }

    /// The next token of a file.
    pub fn token(&mut self, f: &FileRef) -> Res<Token> {
        if !f.open.get() {
            return Ok(Token::End);
        }
        self.fill(f)?;
        let d = f.data.borrow().clone();
        let mut at = f.at.get();
        let r = self.scan(&d, &mut at);
        f.at.set(at);
        r
    }

    /// The rest of a procedure after its brace.
    pub fn procedure(&mut self, f: &FileRef) -> Res<Obj> {
        let mut open: Vec<Vec<Obj>> = vec![Vec::new()];
        loop {
            match self.token(f)? {
                Token::Obj(o) => open.last_mut().unwrap().push(o),
                Token::Open => {
                    if open.len() > 500 {
                        return Err(Stop::Error("limitcheck"));
                    }
                    open.push(Vec::new())
                }
                Token::Close => {
                    let v = open.pop().unwrap();
                    let o = Obj { v: Val::Arr(View::new(v, self.level)), x: true };
                    match open.last_mut() {
                        Some(l) => l.push(o),
                        None => return Ok(o),
                    }
                }
                Token::End => return Err(Stop::Error("syntaxerror")),
            }
        }
    }

    fn scan(&mut self, d: &[u8], at: &mut usize) -> Res<Token> {
        loop {
            let Some(&c) = d.get(*at) else { return Ok(Token::End) };
            *at += 1;
            match c {
                0 | b' ' | b'\t' | b'\r' | b'\n' | 12 => continue,
                b'%' => {
                    while d.get(*at).is_some_and(|c| !matches!(c, b'\r' | b'\n' | 12)) {
                        *at += 1;
                    }
                    continue;
                }
                // What ends a job.
                4 => continue,
                b'{' => return Ok(Token::Open),
                b'}' => return Ok(Token::Close),
                b'[' | b']' => {
                    let n = self.names.get(&[c]);
                    return Ok(Token::Obj(Obj { v: Val::Name(n), x: true }));
                }
                b'(' => return Ok(Token::Obj(self.text(d, at))),
                b'<' => {
                    match d.get(*at) {
                        Some(b'<') => {
                            *at += 1;
                            let n = self.names.get(b"<<");
                            return Ok(Token::Obj(Obj { v: Val::Name(n), x: true }));
                        }
                        Some(b'~') => {
                            let (v, n, _) = file::decode(&Filter::Base85, &d[*at + 1..]);
                            *at += 1 + n;
                            return Ok(Token::Obj(self.string(&v)));
                        }
                        _ => {}
                    }
                    let (v, n, _) = file::decode(&Filter::Hex, &d[*at..]);
                    *at += n;
                    return Ok(Token::Obj(self.string(&v)));
                }
                b'>' => {
                    if d.get(*at) == Some(&b'>') {
                        *at += 1;
                        let n = self.names.get(b">>");
                        return Ok(Token::Obj(Obj { v: Val::Name(n), x: true }));
                    }
                    return Err(Stop::Error("syntaxerror"));
                }
                b')' => return Err(Stop::Error("syntaxerror")),
                128..=159 => return self.binary(c, d, at),
                _ => {}
            }
            let regular = |c: &u8| !matches!(c, 0 | b' ' | b'\t' | b'\r' | b'\n' | 12 | b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%');
            let word = |at: &mut usize| {
                let from = *at;
                while d.get(*at).is_some_and(regular) {
                    *at += 1;
                }
                from..*at
            };
            // One space after a word goes with it.
            let after = |at: &mut usize| match d.get(*at) {
                Some(b'\r') => *at += 1 + (d.get(*at + 1) == Some(&b'\n')) as usize,
                Some(0 | b' ' | b'\t' | b'\n' | 12) => *at += 1,
                _ => {}
            };
            if c == b'/' {
                let now = d.get(*at) == Some(&b'/');
                if now {
                    *at += 1;
                }
                let n = self.names.get(&d[word(at)]);
                after(at);
                if now {
                    return Ok(Token::Obj(self.look(Key::Name(n)).ok_or(UNDEFINED)?));
                }
                return Ok(Token::Obj(Obj::name(n)));
            }
            *at -= 1;
            let w = &d[word(at)];
            after(at);
            if let Some(o) = number(w) {
                return Ok(Token::Obj(o));
            }
            let n = self.names.get(w);
            return Ok(Token::Obj(Obj { v: Val::Name(n), x: true }));
        }
    }

    fn text(&self, d: &[u8], at: &mut usize) -> Obj {
        let mut v = Vec::new();
        let mut deep = 1;
        while let Some(&c) = d.get(*at) {
            *at += 1;
            match c {
                b'(' => deep += 1,
                b')' => {
                    deep -= 1;
                    if deep == 0 {
                        break;
                    }
                }
                b'\r' => {
                    if d.get(*at) == Some(&b'\n') {
                        *at += 1;
                    }
                    v.push(b'\n');
                    continue;
                }
                b'\\' => {
                    let Some(&e) = d.get(*at) else { break };
                    *at += 1;
                    match e {
                        b'n' => v.push(b'\n'),
                        b'r' => v.push(b'\r'),
                        b't' => v.push(b'\t'),
                        b'b' => v.push(8),
                        b'f' => v.push(12),
                        b'0'..=b'7' => {
                            let mut n = (e - b'0') as u32;
                            for _ in 0..2 {
                                match d.get(*at) {
                                    Some(c @ b'0'..=b'7') => {
                                        n = n * 8 + (c - b'0') as u32;
                                        *at += 1;
                                    }
                                    _ => break,
                                }
                            }
                            v.push(n as u8);
                        }
                        b'\n' => {}
                        b'\r' => {
                            if d.get(*at) == Some(&b'\n') {
                                *at += 1;
                            }
                        }
                        e => v.push(e),
                    }
                    continue;
                }
                _ => {}
            }
            v.push(c);
        }
        self.string(&v)
    }

    fn binary(&mut self, c: u8, d: &[u8], at: &mut usize) -> Res<Token> {
        let mut take = |n: usize| {
            let r = d.get(*at..*at + n).ok_or(Stop::Error("syntaxerror"));
            *at += n;
            r
        };
        let o = match c {
            132 | 140 => Obj::int(i32::from_be_bytes(take(4)?.try_into().unwrap()) as i64),
            133 => Obj::int(i32::from_le_bytes(take(4)?.try_into().unwrap()) as i64),
            134 => Obj::int(i16::from_be_bytes(take(2)?.try_into().unwrap()) as i64),
            135 => Obj::int(i16::from_le_bytes(take(2)?.try_into().unwrap()) as i64),
            136 => Obj::int(take(1)?[0] as i8 as i64),
            138 => Obj::real(f32::from_be_bytes(take(4)?.try_into().unwrap()) as f64),
            139 => Obj::real(f32::from_le_bytes(take(4)?.try_into().unwrap()) as f64),
            141 => Obj::bool(take(1)?[0] != 0),
            142..=144 => {
                let n = match c {
                    142 => take(1)?[0] as usize,
                    143 => u16::from_be_bytes(take(2)?.try_into().unwrap()) as usize,
                    _ => u16::from_le_bytes(take(2)?.try_into().unwrap()) as usize,
                };
                let b = take(n)?.to_vec();
                self.string(&b)
            }
            _ => return Err(Stop::Error("syntaxerror")),
        };
        Ok(Token::Obj(o))
    }

    // --- save and restore ---

    pub fn save(&mut self) -> Obj {
        self.level += 1;
        self.bytes += self.gs.size();
        self.saves.push(Saved { undo: self.undo.len(), states: self.states.len(), state: self.gs.clone(), dicts: self.dicts.len() });
        Obj::lit(Val::Save(self.level))
    }

    pub fn restore(&mut self, level: u32) -> Res {
        if level == 0 || level > self.level {
            return Err(Stop::Error("invalidrestore"));
        }
        while self.level >= level {
            let Some(s) = self.saves.pop() else { break };
            while self.undo.len() > s.undo {
                match self.undo.pop().unwrap() {
                    Undo::Dict(d, v, l) => {
                        *d.v.borrow_mut() = v;
                        d.level.set(l);
                    }
                    Undo::Arr(a, v, l) => {
                        *a.v.borrow_mut() = v;
                        a.level.set(l);
                    }
                }
            }
            self.states.truncate(s.states);
            self.gs = s.state;
            self.dicts.truncate(s.dicts.max(3));
            self.level -= 1;
        }
        self.bytes = 0;
        Ok(())
    }
}

pub fn unkey(k: Key) -> Obj {
    match k {
        Key::Name(n) => Obj::name(n),
        Key::Int(i) => Obj::int(i),
        Key::Real(b) => Obj::real(f64::from_bits(b)),
        Key::Bool(b) => Obj::bool(b),
        Key::Other(_) => Obj::null(),
    }
}

/// A word as a number: whole, real or with a base.
pub fn number(w: &[u8]) -> Option<Obj> {
    if !matches!(w.first()?, b'0'..=b'9' | b'+' | b'-' | b'.') {
        return None;
    }
    let t = std::str::from_utf8(w).ok()?;
    if let Ok(v) = t.parse::<i64>() {
        return Some(if v.abs() > i32::MAX as i64 + 1 { Obj::real(v as f64) } else { Obj::int(v) });
    }
    if let Some((b, v)) = t.split_once('#') {
        let b = b.parse::<u32>().ok().filter(|b| (2..=36).contains(b))?;
        return i64::from_str_radix(v, b).ok().map(|v| Obj::int(v as u32 as i32 as i64));
    }
    if w.iter().any(|c| c.is_ascii_alphabetic() && !matches!(c, b'e' | b'E')) || !w.iter().any(|c| c.is_ascii_digit()) {
        return None;
    }
    // Some write two signs or a comma.
    t.parse::<f64>().ok().filter(|v| v.is_finite()).map(Obj::real)
}

fn pair(s: &mut Ps) -> Res<(Obj, Obj)> {
    let b = s.pop()?;
    let a = s.pop()?;
    Ok((a, b))
}

fn math(s: &mut Ps, whole: fn(i64, i64) -> Option<i64>, real: fn(f64, f64) -> f64) -> Res {
    let (a, b) = pair(s)?;
    if let (Val::Int(x), Val::Int(y)) = (&a.v, &b.v) {
        if let Some(v) = whole(*x, *y).filter(|v| v.abs() <= i32::MAX as i64 + 1) {
            return s.push(Obj::int(v));
        }
    }
    let v = real(a.num().ok_or(TYPE)?, b.num().ok_or(TYPE)?);
    if !v.is_finite() {
        return Err(Stop::Error("undefinedresult"));
    }
    s.push(Obj::real(v))
}

fn one(s: &mut Ps, f: fn(f64) -> f64) -> Res {
    let v = f(s.pop_num()?);
    if !v.is_finite() {
        return Err(Stop::Error("undefinedresult"));
    }
    s.push(Obj::real(v))
}

/// Rounds, and leaves whole numbers as they are.
fn round(s: &mut Ps, f: fn(f64) -> f64) -> Res {
    let o = s.pop()?;
    match o.v {
        Val::Int(_) => s.push(o),
        Val::Real(v) => s.push(Obj::real(f(v))),
        _ => Err(TYPE),
    }
}

fn logic(s: &mut Ps, b: fn(bool, bool) -> bool, i: fn(i64, i64) -> i64) -> Res {
    let (x, y) = pair(s)?;
    match (&x.v, &y.v) {
        (Val::Bool(x), Val::Bool(y)) => s.push(Obj::bool(b(*x, *y))),
        (Val::Int(x), Val::Int(y)) => s.push(Obj::int(i(*x, *y) as i32 as i64)),
        _ => Err(TYPE),
    }
}

fn compare(s: &mut Ps, f: fn(std::cmp::Ordering) -> bool) -> Res {
    let (a, b) = pair(s)?;
    let o = match (&a.v, &b.v) {
        (Val::Str(a), Val::Str(b)) => a.to_vec().cmp(&b.to_vec()),
        _ => a.num().zip(b.num()).ok_or(TYPE)?.partial_cmp_total(),
    };
    s.push(Obj::bool(f(o)))
}

trait Total {
    fn partial_cmp_total(self) -> std::cmp::Ordering;
}
impl Total for (f64, f64) {
    fn partial_cmp_total(self) -> std::cmp::Ordering {
        self.0.partial_cmp(&self.1).unwrap_or(std::cmp::Ordering::Equal)
    }
}

fn mark(s: &Ps) -> Res<usize> {
    s.st.iter().rposition(|o| matches!(o.v, Val::Mark)).ok_or(Stop::Error("unmatchedmark"))
}

/// What `cvs` and `=` write.
pub fn shown(s: &Ps, o: &Obj) -> Vec<u8> {
    match &o.v {
        Val::Int(v) => v.to_string().into_bytes(),
        Val::Real(v) => {
            let v = *v;
            // Six digits, as printers wrote them.
            let e = if v == 0.0 { 0 } else { format!("{v:.5e}").split_once('e').and_then(|e| e.1.parse::<i32>().ok()).unwrap_or(0) };
            let trim = |t: String| if t.contains('.') { t.trim_end_matches('0').trim_end_matches('.').to_string() } else { t };
            let t = if (-4..6).contains(&e) { trim(format!("{v:.*}", (5 - e).max(0) as usize)) } else { format!("{}e{}{:02}", trim(format!("{:.5}", v / 10f64.powi(e))), if e < 0 { '-' } else { '+' }, e.abs()) };
            (if t.contains(['.', 'e']) { t } else { t + ".0" }).into_bytes()
        }
        Val::Bool(b) => b.to_string().into_bytes(),
        Val::Name(n) => s.names.text(*n).to_vec(),
        Val::Str(t) => t.to_vec(),
        Val::Op(i) => s.ops[*i as usize].0.as_bytes().to_vec(),
        _ => b"--nostringval--".to_vec(),
    }
}

/// The operators of this part.
pub fn operators() -> Vec<(&'static str, Action)> {
    vec![
        // The operand stack.
        ("pop", |s| s.pop().map(drop)),
        ("exch", |s| {
            let (a, b) = pair(s)?;
            s.push(b)?;
            s.push(a)
        }),
        ("dup", |s| {
            let o = s.st.last().cloned().ok_or(Stop::Error("stackunderflow"))?;
            s.push(o)
        }),
        ("copy", |s| {
            let o = s.pop()?;
            match o.v {
                Val::Int(n) => {
                    let n = usize::try_from(n).map_err(|_| RANGE)?;
                    let from = s.st.len().checked_sub(n).ok_or(Stop::Error("stackunderflow"))?;
                    let v = s.st[from..].to_vec();
                    v.into_iter().try_for_each(|o| s.push(o))
                }
                Val::Arr(to) => {
                    let from = s.pop_arr()?.to_vec();
                    if from.len() > to.len {
                        return Err(RANGE);
                    }
                    let n = from.len();
                    s.store(&to, 0, from);
                    s.push(Obj { v: Val::Arr(to.part(0, n)), x: o.x })
                }
                Val::Str(to) => {
                    let from = s.pop_str()?.to_vec();
                    if from.len() > to.len {
                        return Err(RANGE);
                    }
                    to.data.v.borrow_mut()[to.at..to.at + from.len()].copy_from_slice(&from);
                    s.push(Obj { v: Val::Str(to.part(0, from.len())), x: o.x })
                }
                Val::Dict(to) => {
                    let from = s.pop_dict()?.v.borrow().clone();
                    for (k, v) in from.iter() {
                        s.put(&to, *k, v.clone());
                    }
                    s.push(Obj { v: Val::Dict(to), x: o.x })
                }
                Val::State(to) => {
                    let Val::State(from) = s.pop()?.v else { return Err(TYPE) };
                    let g = from.borrow().clone();
                    *to.borrow_mut() = g;
                    s.push(Obj::lit(Val::State(to)))
                }
                _ => Err(TYPE),
            }
        }),
        ("index", |s| {
            let n = usize::try_from(s.pop_int()?).map_err(|_| RANGE)?;
            let o = s.st.len().checked_sub(n + 1).map(|i| s.st[i].clone()).ok_or(RANGE)?;
            s.push(o)
        }),
        ("roll", |s| {
            let j = s.pop_int()?;
            let n = usize::try_from(s.pop_int()?).map_err(|_| RANGE)?;
            let from = s.st.len().checked_sub(n).ok_or(Stop::Error("stackunderflow"))?;
            if n > 0 {
                s.st[from..].rotate_right(j.rem_euclid(n as i64) as usize);
            }
            Ok(())
        }),
        ("clear", |s| {
            s.st.clear();
            Ok(())
        }),
        ("count", |s| s.push(Obj::int(s.st.len() as i64))),
        ("mark", |s| s.push(Obj::lit(Val::Mark))),
        ("[", |s| s.push(Obj::lit(Val::Mark))),
        ("<<", |s| s.push(Obj::lit(Val::Mark))),
        ("cleartomark", |s| {
            let i = mark(s)?;
            s.st.truncate(i);
            Ok(())
        }),
        ("counttomark", |s| {
            let i = mark(s)?;
            s.push(Obj::int((s.st.len() - i - 1) as i64))
        }),
        ("]", |s| {
            let i = mark(s)?;
            let v = s.st.split_off(i + 1);
            s.st.pop();
            s.bytes += 64 + v.len() * 24;
            let a = s.array(v);
            s.push(a)
        }),
        (">>", |s| {
            let i = mark(s)?;
            let v = s.st.split_off(i + 1);
            s.st.pop();
            if v.len() % 2 != 0 {
                return Err(RANGE);
            }
            let d = s.dict();
            for p in v.chunks_exact(2) {
                let k = s.key(&p[0])?;
                d.v.borrow_mut().put(k, p[1].clone());
            }
            s.push(Obj::lit(Val::Dict(d)))
        }),
        // Numbers.
        ("add", |s| math(s, |a, b| a.checked_add(b), |a, b| a + b)),
        ("sub", |s| math(s, |a, b| a.checked_sub(b), |a, b| a - b)),
        ("mul", |s| math(s, |a, b| a.checked_mul(b), |a, b| a * b)),
        ("div", |s| math(s, |_, _| None, |a, b| a / b)),
        ("idiv", |s| {
            let (b, a) = (s.pop()?.whole().ok_or(TYPE)?, s.pop()?.whole().ok_or(TYPE)?);
            if b == 0 {
                return Err(Stop::Error("undefinedresult"));
            }
            s.push(Obj::int(a.wrapping_div(b)))
        }),
        ("mod", |s| {
            let (b, a) = (s.pop()?.whole().ok_or(TYPE)?, s.pop()?.whole().ok_or(TYPE)?);
            if b == 0 {
                return Err(Stop::Error("undefinedresult"));
            }
            s.push(Obj::int(a.wrapping_rem(b)))
        }),
        ("abs", |s| {
            let o = s.pop()?;
            match o.v {
                Val::Int(v) => s.push(Obj::int(v.abs())),
                Val::Real(v) => s.push(Obj::real(v.abs())),
                _ => Err(TYPE),
            }
        }),
        ("neg", |s| {
            let o = s.pop()?;
            match o.v {
                Val::Int(v) => s.push(Obj::int(-v)),
                Val::Real(v) => s.push(Obj::real(-v)),
                _ => Err(TYPE),
            }
        }),
        ("ceiling", |s| round(s, f64::ceil)),
        ("floor", |s| round(s, f64::floor)),
        ("round", |s| round(s, |v| (v + 0.5).floor())),
        ("truncate", |s| round(s, f64::trunc)),
        ("sqrt", |s| one(s, f64::sqrt)),
        ("sin", |s| {
            let v = s.pop_num()?;
            let r = v.rem_euclid(360.0);
            s.push(Obj::real(if r == 0.0 || r == 180.0 { 0.0 } else if r == 90.0 { 1.0 } else if r == 270.0 { -1.0 } else { r.to_radians().sin() }))
        }),
        ("cos", |s| {
            let v = s.pop_num()?;
            let r = v.rem_euclid(360.0);
            s.push(Obj::real(if r == 90.0 || r == 270.0 { 0.0 } else if r == 0.0 { 1.0 } else if r == 180.0 { -1.0 } else { r.to_radians().cos() }))
        }),
        ("atan", |s| {
            let [a, b] = s.pop_nums()?;
            if a == 0.0 && b == 0.0 {
                return Err(Stop::Error("undefinedresult"));
            }
            s.push(Obj::real(a.atan2(b).to_degrees().rem_euclid(360.0)))
        }),
        ("exp", |s| {
            let [a, b] = s.pop_nums()?;
            let v = a.powf(b);
            if v.is_finite() { s.push(Obj::real(v)) } else { Err(Stop::Error("undefinedresult")) }
        }),
        ("ln", |s| one(s, f64::ln)),
        ("log", |s| one(s, f64::log10)),
        ("rand", |s| {
            s.rand = (s.rand as u64 * 16807 % 0x7FFF_FFFF) as u32;
            s.push(Obj::int(s.rand as i64))
        }),
        ("srand", |s| {
            s.rand = (s.pop_int()?.unsigned_abs() as u32 % 0x7FFF_FFFE).max(1);
            Ok(())
        }),
        ("rrand", |s| s.push(Obj::int(s.rand as i64))),
        ("max", |s| math(s, |a, b| Some(a.max(b)), f64::max)),
        ("min", |s| math(s, |a, b| Some(a.min(b)), f64::min)),
        // Comparing.
        ("eq", |s| {
            let (a, b) = pair(s)?;
            let r = same(s, &a, &b);
            s.push(Obj::bool(r))
        }),
        ("ne", |s| {
            let (a, b) = pair(s)?;
            let r = same(s, &a, &b);
            s.push(Obj::bool(!r))
        }),
        ("gt", |s| compare(s, |o| o.is_gt())),
        ("ge", |s| compare(s, |o| o.is_ge())),
        ("lt", |s| compare(s, |o| o.is_lt())),
        ("le", |s| compare(s, |o| o.is_le())),
        ("and", |s| logic(s, |a, b| a && b, |a, b| a & b)),
        ("or", |s| logic(s, |a, b| a || b, |a, b| a | b)),
        ("xor", |s| logic(s, |a, b| a != b, |a, b| a ^ b)),
        ("not", |s| match s.pop()?.v {
            Val::Bool(b) => s.push(Obj::bool(!b)),
            Val::Int(i) => s.push(Obj::int(!i)),
            _ => Err(TYPE),
        }),
        ("bitshift", |s| {
            let (n, v) = (s.pop_int()?, s.pop_int()? as i32 as u32);
            let r = if n.abs() > 31 { 0 } else if n >= 0 { v << n } else { v >> -n };
            s.push(Obj::int(r as i32 as i64))
        }),
        // Arrays and strings.
        ("array", |s| {
            let n = usize::try_from(s.pop_int()?).ok().filter(|n| *n <= 10_000_000).ok_or(RANGE)?;
            s.bytes += n * 24;
            if s.bytes > MOST_BYTES {
                return Err(Stop::Error("VMerror"));
            }
            let a = s.array(vec![Obj::null(); n]);
            s.push(a)
        }),
        ("string", |s| {
            let n = usize::try_from(s.pop_int()?).ok().filter(|n| *n <= 200_000_000).ok_or(RANGE)?;
            s.bytes += n;
            if s.bytes > MOST_BYTES {
                return Err(Stop::Error("VMerror"));
            }
            let a = Obj::lit(Val::Str(View::new(vec![0; n], s.level)));
            s.push(a)
        }),
        ("length", |s| {
            let o = s.pop()?;
            let n = match &o.v {
                Val::Arr(a) => a.len,
                Val::Str(a) => a.len,
                Val::Dict(d) => d.v.borrow().len(),
                Val::Name(n) => s.names.text(*n).len(),
                _ => return Err(TYPE),
            };
            s.push(Obj::int(n as i64))
        }),
        ("get", |s| {
            let k = s.pop()?;
            let o = s.pop()?;
            let v = match &o.v {
                Val::Arr(a) => a.get(k.whole().and_then(|k| usize::try_from(k).ok()).ok_or(RANGE)?).ok_or(RANGE)?,
                Val::Str(a) => Obj::int(a.get(k.whole().and_then(|k| usize::try_from(k).ok()).ok_or(RANGE)?).ok_or(RANGE)? as i64),
                Val::Dict(d) => {
                    let k = s.key(&k)?;
                    let v = d.v.borrow().get(k).cloned();
                    v.ok_or(UNDEFINED)?
                }
                _ => return Err(TYPE),
            };
            s.push(v)
        }),
        ("put", |s| {
            let v = s.pop()?;
            let k = s.pop()?;
            let o = s.pop()?;
            match &o.v {
                Val::Arr(a) => {
                    let i = k.whole().and_then(|k| usize::try_from(k).ok()).filter(|i| *i < a.len).ok_or(RANGE)?;
                    s.store(a, i, vec![v]);
                }
                Val::Str(a) => {
                    let i = k.whole().and_then(|k| usize::try_from(k).ok()).filter(|i| *i < a.len).ok_or(RANGE)?;
                    a.data.v.borrow_mut()[a.at + i] = v.whole().ok_or(TYPE)? as u8;
                }
                Val::Dict(d) => {
                    let k = s.key(&k)?;
                    s.put(d, k, v);
                }
                _ => return Err(TYPE),
            }
            Ok(())
        }),
        ("getinterval", |s| {
            let (n, i) = (s.pop_int()?, s.pop_int()?);
            let o = s.pop()?;
            let (n, i) = (usize::try_from(n).map_err(|_| RANGE)?, usize::try_from(i).map_err(|_| RANGE)?);
            let v = match &o.v {
                Val::Arr(a) if i + n <= a.len => Val::Arr(a.part(i, n)),
                Val::Str(a) if i + n <= a.len => Val::Str(a.part(i, n)),
                Val::Arr(_) | Val::Str(_) => return Err(RANGE),
                _ => return Err(TYPE),
            };
            s.push(Obj { v, x: o.x })
        }),
        ("putinterval", |s| {
            let v = s.pop()?;
            let i = usize::try_from(s.pop_int()?).map_err(|_| RANGE)?;
            let o = s.pop()?;
            match (&o.v, &v.v) {
                (Val::Arr(a), Val::Arr(b)) if i + b.len <= a.len => {
                    let v = b.to_vec();
                    s.store(a, i, v);
                    Ok(())
                }
                (Val::Str(a), Val::Str(b)) if i + b.len <= a.len => {
                    let v = b.to_vec();
                    a.data.v.borrow_mut()[a.at + i..a.at + i + v.len()].copy_from_slice(&v);
                    Ok(())
                }
                (Val::Arr(_), Val::Arr(_)) | (Val::Str(_), Val::Str(_)) => Err(RANGE),
                _ => Err(TYPE),
            }
        }),
        ("aload", |s| {
            let o = s.pop()?;
            for v in o.arr().ok_or(TYPE)?.to_vec() {
                s.push(v)?;
            }
            s.push(o)
        }),
        ("astore", |s| {
            let o = s.pop()?;
            let a = o.arr().ok_or(TYPE)?.clone();
            let from = s.st.len().checked_sub(a.len).ok_or(Stop::Error("stackunderflow"))?;
            let v = s.st.split_off(from);
            s.store(&a, 0, v);
            s.push(o)
        }),
        ("packedarray", |s| {
            let n = usize::try_from(s.pop_int()?).map_err(|_| RANGE)?;
            let from = s.st.len().checked_sub(n).ok_or(Stop::Error("stackunderflow"))?;
            let v = s.st.split_off(from);
            let a = s.array(v);
            s.push(a)
        }),
        ("setpacking", |s| {
            s.packing = s.pop_bool()?;
            Ok(())
        }),
        ("currentpacking", |s| s.push(Obj::bool(s.packing))),
        ("anchorsearch", |s| {
            let seek = s.pop_str()?.to_vec();
            let o = s.pop()?;
            let t = o.str().cloned().ok_or(TYPE)?;
            if t.to_vec().starts_with(&seek) {
                let n = seek.len();
                s.push(Obj::lit(Val::Str(t.part(n, t.len - n))))?;
                s.push(Obj::lit(Val::Str(t.part(0, n))))?;
                return s.push(Obj::bool(true));
            }
            s.push(o)?;
            s.push(Obj::bool(false))
        }),
        ("search", |s| {
            let seek = s.pop_str()?.to_vec();
            let o = s.pop()?;
            let t = o.str().cloned().ok_or(TYPE)?;
            let n = seek.len();
            let i = if n == 0 { Some(0) } else { t.to_vec().windows(n).position(|w| w == &seek[..]) };
            if let Some(i) = i {
                s.push(Obj::lit(Val::Str(t.part(i + n, t.len - i - n))))?;
                s.push(Obj::lit(Val::Str(t.part(i, n))))?;
                s.push(Obj::lit(Val::Str(t.part(0, i))))?;
                return s.push(Obj::bool(true));
            }
            s.push(o)?;
            s.push(Obj::bool(false))
        }),
        ("token", |s| {
            let o = s.pop()?;
            let (f, text) = match &o.v {
                Val::File(f) => (f.clone(), None),
                Val::Str(t) => (Rc::new(File::new(Rc::from(t.to_vec()))), Some(t.clone())),
                _ => return Err(TYPE),
            };
            let v = match s.token(&f)? {
                Token::Obj(o) => Some(o),
                Token::Open => Some(s.procedure(&f)?),
                Token::Close => return Err(Stop::Error("syntaxerror")),
                Token::End => None,
            };
            let Some(v) = v else { return s.push(Obj::bool(false)) };
            if let Some(t) = text {
                let at = f.at.get().min(t.len);
                s.push(Obj::lit(Val::Str(t.part(at, t.len - at))))?;
            }
            s.push(v)?;
            s.push(Obj::bool(true))
        }),
        // Dictionaries.
        ("dict", |s| {
            s.pop_int()?;
            s.bytes += 100;
            let d = s.dict();
            s.push(Obj::lit(Val::Dict(d)))
        }),
        ("maxlength", |s| {
            let n = s.pop_dict()?.v.borrow().len();
            s.push(Obj::int(n as i64 + 100))
        }),
        ("begin", |s| {
            let d = s.pop_dict()?;
            if s.dicts.len() > 500 {
                return Err(Stop::Error("dictstackoverflow"));
            }
            s.dicts.push(d);
            Ok(())
        }),
        ("end", |s| {
            if s.dicts.len() <= 3 {
                return Err(Stop::Error("dictstackunderflow"));
            }
            s.dicts.pop();
            Ok(())
        }),
        ("def", |s| {
            let v = s.pop()?;
            let k = s.pop()?;
            let k = s.key(&k)?;
            let d = s.dicts.last().unwrap().clone();
            s.put(&d, k, v);
            Ok(())
        }),
        ("load", |s| {
            let k = s.pop()?;
            let k = s.key(&k)?;
            let v = s.look(k).ok_or(UNDEFINED)?;
            s.push(v)
        }),
        ("store", |s| {
            let v = s.pop()?;
            let k = s.pop()?;
            let k = s.key(&k)?;
            let d = s.dicts.iter().rev().find(|d| d.v.borrow().get(k).is_some()).unwrap_or(s.dicts.last().unwrap()).clone();
            s.put(&d, k, v);
            Ok(())
        }),
        ("undef", |s| {
            let k = s.pop()?;
            let k = s.key(&k)?;
            let d = s.pop_dict()?;
            if d.v.borrow().get(k).is_some() {
                // Through `put` so that it can be brought back.
                s.put(&d, k, Obj::null());
                d.v.borrow_mut().remove(k);
            }
            Ok(())
        }),
        ("known", |s| {
            let k = s.pop()?;
            let k = s.key(&k)?;
            let r = s.pop_dict()?.v.borrow().get(k).is_some();
            s.push(Obj::bool(r))
        }),
        ("where", |s| {
            let k = s.pop()?;
            let k = s.key(&k)?;
            let d = s.dicts.iter().rev().find(|d| d.v.borrow().get(k).is_some()).cloned();
            match d {
                Some(d) => {
                    s.push(Obj::lit(Val::Dict(d)))?;
                    s.push(Obj::bool(true))
                }
                None => s.push(Obj::bool(false)),
            }
        }),
        ("currentdict", |s| s.push(Obj::lit(Val::Dict(s.dicts.last().unwrap().clone())))),
        ("countdictstack", |s| s.push(Obj::int(s.dicts.len() as i64))),
        ("dictstack", |s| {
            let o = s.pop()?;
            let a = o.arr().ok_or(TYPE)?.clone();
            let v: Vec<Obj> = s.dicts.iter().map(|d| Obj::lit(Val::Dict(d.clone()))).collect();
            if v.len() > a.len {
                return Err(RANGE);
            }
            let n = v.len();
            s.store(&a, 0, v);
            s.push(Obj::lit(Val::Arr(a.part(0, n))))
        }),
        ("cleardictstack", |s| {
            s.dicts.truncate(3);
            Ok(())
        }),
        // Control.
        ("exec", |s| {
            let o = s.pop()?;
            s.start(o, true)
        }),
        ("if", |s| {
            let p = s.pop_proc()?;
            if s.pop_bool()? { s.begin(p) } else { Ok(()) }
        }),
        ("ifelse", |s| {
            let b = s.pop_proc()?;
            let a = s.pop_proc()?;
            let c = s.pop_bool()?;
            s.begin(if c { a } else { b })
        }),
        ("for", |s| {
            let p = s.pop_proc()?;
            let (c, b, a) = (s.pop()?, s.pop()?, s.pop()?);
            let whole = matches!((&a.v, &b.v), (Val::Int(_), Val::Int(_)));
            let (a, b, c) = (a.num().ok_or(TYPE)?, b.num().ok_or(TYPE)?, c.num().ok_or(TYPE)?);
            s.exec.push(Frame::For(a, b, c, p, whole));
            Ok(())
        }),
        ("repeat", |s| {
            let p = s.pop_proc()?;
            let n = s.pop_int()?;
            if n < 0 {
                return Err(RANGE);
            }
            s.exec.push(Frame::Repeat(n, p));
            Ok(())
        }),
        ("loop", |s| {
            let p = s.pop_proc()?;
            s.exec.push(Frame::Loop(p));
            Ok(())
        }),
        ("forall", |s| {
            let p = s.pop_proc()?;
            let o = s.pop()?;
            s.exec.push(match &o.v {
                Val::Arr(a) => Frame::ForArr(a.clone(), 0, p),
                Val::Str(a) => Frame::ForStr(a.clone(), 0, p),
                Val::Dict(d) => Frame::ForDict(d.v.borrow().iter().cloned().collect(), 0, p),
                _ => return Err(TYPE),
            });
            Ok(())
        }),
        ("exit", |_| Err(Stop::Exit)),
        ("stop", |_| Err(Stop::Stop)),
        ("quit", |_| Err(Stop::Quit)),
        ("stopped", |s| {
            let o = s.pop()?;
            s.trail.clear();
            s.exec.push(Frame::Stopped);
            s.guarded += 1;
            s.start(o, true)
        }),
        ("countexecstack", |s| s.push(Obj::int(s.exec.len() as i64))),
        ("execstack", |s| {
            let a = s.pop_arr()?;
            s.push(Obj::lit(Val::Arr(a.part(0, 0))))
        }),
        ("start", |_| Ok(())),
        // Kinds and attributes.
        ("type", |s| {
            let o = s.pop()?;
            let t = match o.v {
                Val::Null => "nulltype",
                Val::Mark => "marktype",
                Val::Bool(_) => "booleantype",
                Val::Int(_) => "integertype",
                Val::Real(_) => "realtype",
                Val::Name(_) => "nametype",
                Val::Str(_) => "stringtype",
                Val::Arr(_) => "arraytype",
                Val::Dict(_) => "dicttype",
                Val::Op(_) => "operatortype",
                Val::File(_) => "filetype",
                Val::Save(_) => "savetype",
                Val::State(_) => "gstatetype",
            };
            let n = s.name(t);
            s.push(Obj { v: Val::Name(n), x: true })
        }),
        ("cvlit", |s| {
            let o = s.pop()?;
            s.push(Obj { x: false, ..o })
        }),
        ("cvx", |s| {
            let o = s.pop()?;
            s.push(Obj { x: true, ..o })
        }),
        ("xcheck", |s| {
            let o = s.pop()?;
            s.push(Obj::bool(o.x))
        }),
        ("executeonly", |_| Ok(())),
        ("noaccess", |_| Ok(())),
        ("readonly", |_| Ok(())),
        ("rcheck", |s| {
            s.pop()?;
            s.push(Obj::bool(true))
        }),
        ("wcheck", |s| {
            s.pop()?;
            s.push(Obj::bool(true))
        }),
        ("cvi", |s| {
            let o = s.pop()?;
            let v = match &o.v {
                Val::Str(t) => number(t.to_vec().trim_ascii()).ok_or(TYPE)?,
                _ => o,
            };
            s.push(Obj::int(v.whole().ok_or(TYPE)?))
        }),
        ("cvr", |s| {
            let o = s.pop()?;
            let v = match &o.v {
                Val::Str(t) => number(t.to_vec().trim_ascii()).ok_or(TYPE)?,
                _ => o,
            };
            s.push(Obj::real(v.num().ok_or(TYPE)?))
        }),
        ("cvn", |s| {
            let o = s.pop()?;
            let n = s.names.get(&o.str().ok_or(TYPE)?.to_vec());
            s.push(Obj { v: Val::Name(n), x: o.x })
        }),
        ("cvs", |s| {
            let t = s.pop_str()?;
            let o = s.pop()?;
            let v = shown(s, &o);
            if v.len() > t.len {
                return Err(RANGE);
            }
            t.data.v.borrow_mut()[t.at..t.at + v.len()].copy_from_slice(&v);
            s.push(Obj::lit(Val::Str(t.part(0, v.len()))))
        }),
        ("cvrs", |s| {
            let t = s.pop_str()?;
            let base = s.pop_int()?;
            let o = s.pop()?;
            let v = if base == 10 {
                shown(s, &o)
            } else {
                let mut n = o.whole().ok_or(TYPE)? as i32 as u32;
                let base = u32::try_from(base).ok().filter(|b| (2..=36).contains(b)).ok_or(RANGE)?;
                let mut v = Vec::new();
                loop {
                    v.push(char::from_digit(n % base, base).unwrap().to_ascii_uppercase() as u8);
                    n /= base;
                    if n == 0 {
                        break;
                    }
                }
                v.reverse();
                v
            };
            if v.len() > t.len {
                return Err(RANGE);
            }
            t.data.v.borrow_mut()[t.at..t.at + v.len()].copy_from_slice(&v);
            s.push(Obj::lit(Val::Str(t.part(0, v.len()))))
        }),
        // Files.
        ("currentfile", |s| {
            let f = s.current_file().unwrap_or_else(|| Rc::new(File::new(Rc::from([]))));
            s.push(Obj::lit(Val::File(f)))
        }),
        ("file", |s| {
            let _mode = s.pop_str()?;
            let n = s.pop_str()?.to_vec();
            match &n[..] {
                b"%stdin" | b"%lineedit" | b"%statementedit" => {
                    let f = s.main.clone().ok_or(Stop::Error("undefinedfilename"))?;
                    s.push(Obj::lit(Val::File(f)))
                }
                b"%stdout" | b"%stderr" => {
                    let f = Rc::new(File::new(Rc::from([])));
                    s.push(Obj::lit(Val::File(f)))
                }
                // Programs get nothing of the computer that they run on.
                _ => Err(Stop::Error("undefinedfilename")),
            }
        }),
        ("run", |s| {
            s.pop()?;
            Err(Stop::Error("undefinedfilename"))
        }),
        ("deletefile", |s| {
            s.pop()?;
            Err(Stop::Error("undefinedfilename"))
        }),
        ("renamefile", |s| {
            s.pop()?;
            s.pop()?;
            Err(Stop::Error("undefinedfilename"))
        }),
        ("filenameforall", |s| {
            s.pop()?;
            s.pop()?;
            s.pop().map(drop)
        }),
        ("status", |s| {
            let o = s.pop()?;
            s.push(Obj::bool(matches!(&o.v, Val::File(f) if f.open.get())))
        }),
        ("closefile", |s| {
            let f = s.pop_file()?;
            f.sync();
            f.open.set(false);
            Ok(())
        }),
        ("flushfile", |s| {
            let f = s.pop_file()?;
            s.fill(&f)?;
            f.at.set(f.data.borrow().len());
            Ok(())
        }),
        ("resetfile", |s| s.pop().map(drop)),
        ("flush", |_| Ok(())),
        ("bytesavailable", |s| {
            let f = s.pop_file()?;
            s.fill(&f)?;
            s.push(Obj::int(f.left() as i64))
        }),
        ("fileposition", |s| {
            let f = s.pop_file()?;
            s.push(Obj::int(f.at.get() as i64))
        }),
        ("setfileposition", |s| {
            let n = s.pop_int()?;
            let f = s.pop_file()?;
            s.fill(&f)?;
            f.at.set((n.max(0) as usize).min(f.data.borrow().len()));
            Ok(())
        }),
        ("read", |s| {
            let f = s.pop_file()?;
            s.fill(&f)?;
            match f.byte() {
                Some(b) => {
                    s.push(Obj::int(b as i64))?;
                    s.push(Obj::bool(true))
                }
                None => s.push(Obj::bool(false)),
            }
        }),
        ("readstring", |s| {
            let t = s.pop_str()?;
            let f = s.pop_file()?;
            s.fill(&f)?;
            let d = f.data.borrow().clone();
            let at = f.at.get().min(d.len());
            let n = t.len.min(d.len() - at);
            t.data.v.borrow_mut()[t.at..t.at + n].copy_from_slice(&d[at..at + n]);
            f.at.set(at + n);
            s.push(Obj::lit(Val::Str(t.part(0, n))))?;
            s.push(Obj::bool(n == t.len))
        }),
        ("readhexstring", |s| {
            let t = s.pop_str()?;
            let f = s.pop_file()?;
            s.fill(&f)?;
            let d = f.data.borrow().clone();
            let mut at = f.at.get();
            let (mut n, mut high) = (0, None);
            while n < t.len {
                let Some(c) = d.get(at) else { break };
                at += 1;
                let Some(h) = (*c as char).to_digit(16) else { continue };
                match high.take() {
                    None => high = Some(h),
                    Some(g) => {
                        t.data.v.borrow_mut()[t.at + n] = (g << 4 | h) as u8;
                        n += 1;
                    }
                }
            }
            f.at.set(at);
            s.push(Obj::lit(Val::Str(t.part(0, n))))?;
            s.push(Obj::bool(n == t.len))
        }),
        ("readline", |s| {
            let t = s.pop_str()?;
            let f = s.pop_file()?;
            s.fill(&f)?;
            let d = f.data.borrow().clone();
            let from = f.at.get().min(d.len());
            let n = d[from..].iter().position(|c| matches!(c, b'\r' | b'\n'));
            let line = &d[from..from + n.unwrap_or(d.len() - from)];
            if line.len() > t.len {
                return Err(RANGE);
            }
            t.data.v.borrow_mut()[t.at..t.at + line.len()].copy_from_slice(line);
            let mut at = from + line.len();
            if n.is_some() {
                at += 1 + (d[at] == b'\r' && d.get(at + 1) == Some(&b'\n')) as usize;
            }
            f.at.set(at);
            s.push(Obj::lit(Val::Str(t.part(0, line.len()))))?;
            s.push(Obj::bool(n.is_some()))
        }),
        ("write", |s| {
            s.pop()?;
            s.pop().map(drop)
        }),
        ("writestring", |s| {
            s.pop()?;
            s.pop().map(drop)
        }),
        ("writehexstring", |s| {
            s.pop()?;
            s.pop().map(drop)
        }),
        ("printobject", |s| {
            s.pop()?;
            s.pop().map(drop)
        }),
        // What goes to the terminal is of no use here.
        ("print", |s| s.pop_str().map(drop)),
        ("=", |s| s.pop().map(drop)),
        ("==", |s| s.pop().map(drop)),
        ("pstack", |_| Ok(())),
        ("stack", |_| Ok(())),
        ("prompt", |_| Ok(())),
        ("echo", |s| s.pop().map(drop)),
        ("executive", |_| Ok(())),
        ("eexec", |s| {
            let o = s.pop()?;
            let f = match &o.v {
                Val::File(f) => f.clone(),
                Val::Str(t) => Rc::new(File::new(Rc::from(t.to_vec()))),
                _ => return Err(TYPE),
            };
            s.fill(&f)?;
            let d = f.data.borrow().clone();
            let at = f.at.get().min(d.len());
            let (v, places) = file::eexec(&d[at..], at);
            let g = File::new(Rc::from(v));
            *g.below.borrow_mut() = Some((f, places));
            // With the system's names first, as the fonts expect.
            s.exec.push(Frame::File(Rc::new(g)));
            let system = s.system.clone();
            s.dicts.push(system);
            Ok(())
        }),
        ("filter", |s| {
            let n = s.pop_name()?;
            let n = s.names.text(n);
            let mut o = s.pop()?;
            let mut params = None;
            let mut until = None;
            if &n[..] == b"SubFileDecode" {
                // A dictionary, or a count and a text.
                if let Val::Dict(d) = &o.v {
                    let (c, t) = (s.name("EODCount"), s.name("EODString"));
                    let c = Ps::get(d, c).and_then(|c| c.whole()).unwrap_or(0);
                    let t = Ps::get(d, t).and_then(|t| t.str().map(|t| t.to_vec())).unwrap_or_default();
                    until = Some((t, c));
                } else {
                    let t = o.str().ok_or(TYPE)?.to_vec();
                    until = Some((t, s.pop_int()?));
                }
                o = s.pop()?;
            }
            if let Val::Dict(d) = &o.v {
                params = Some(d.clone());
                o = s.pop()?;
                // Some filters have a dictionary of their own and another.
                if matches!(o.v, Val::Dict(_)) {
                    o = s.pop()?;
                }
            }
            let mut p = |k: &str, usual: i32| {
                let k = s.names.get(k.as_bytes());
                params.as_ref().and_then(|d| Ps::get(d, k)).and_then(|v| if let Val::Bool(b) = v.v { Some(b as i32) } else { v.whole().map(|v| v as i32) }).unwrap_or(usual)
            };
            let guess = super::file::Predict { kind: p("Predictor", 1), colors: p("Colors", 1), bits: p("BitsPerComponent", 8), columns: p("Columns", 1) };
            let f = match &n[..] {
                b"ASCIIHexDecode" => Filter::Hex,
                b"ASCII85Decode" => Filter::Base85,
                b"LZWDecode" => Filter::Lzw(p("EarlyChange", 1) != 0, guess),
                b"FlateDecode" => Filter::Flate(guess),
                b"RunLengthDecode" => Filter::Runs,
                b"CCITTFaxDecode" => Filter::Fax(Rc::new(crate::codec::ccitt::CcittParams {
                    k: p("K", 0),
                    end_of_line: p("EndOfLine", 0) != 0,
                    encoded_byte_align: p("EncodedByteAlign", 0) != 0,
                    columns: p("Columns", 1728).max(1) as u32,
                    rows: p("Rows", 0).max(0) as u32,
                    end_of_block: p("EndOfBlock", 1) != 0,
                    black_is_1: p("BlackIs1", 0) != 0,
                    damaged_rows_before_error: 0,
                })),
                b"DCTDecode" => Filter::Jpeg(None),
                b"SubFileDecode" => {
                    let (t, c) = until.unwrap();
                    Filter::Until(Rc::from(t), c.max(0) as usize)
                }
                b"ReusableStreamDecode" | b"NullEncode" => Filter::Plain,
                n if n.ends_with(b"Encode") => Filter::Plain,
                _ => return Err(UNDEFINED),
            };
            let g = Rc::new(File::filter(f, o));
            if &n[..] == b"ReusableStreamDecode" {
                // Filters that it names itself come first.
                if let Some(d) = &params {
                    let k = s.name("Filter");
                    if let Some(v) = Ps::get(d, k) {
                        let list = match &v.v {
                            Val::Name(n) => vec![Obj::name(*n)],
                            Val::Arr(a) => a.to_vec(),
                            _ => Vec::new(),
                        };
                        let k = s.name("DecodeParms");
                        let parms = Ps::get(d, k);
                        let (_, mut from) = g.todo.borrow_mut().take().unwrap();
                        for (i, n) in list.into_iter().enumerate() {
                            s.push(from)?;
                            let own = parms.as_ref().and_then(|p| if let Val::Arr(a) = &p.v { a.get(i) } else { Some(p.clone()) });
                            if let Some(d) = own.filter(|d| matches!(d.v, Val::Dict(_))) {
                                s.push(d)?;
                            }
                            s.push(n)?;
                            let k = s.name("filter");
                            s.start(Obj { v: Val::Name(k), x: true }, true)?;
                            from = s.pop()?;
                        }
                        *g.todo.borrow_mut() = Some((Filter::Plain, from));
                    }
                }
                s.fill(&g)?;
            }
            s.push(Obj::lit(Val::File(g)))
        }),
        // Memory and the machine.
        ("save", |s| {
            let o = s.save();
            s.push(o)
        }),
        ("restore", |s| {
            let Val::Save(l) = s.pop()?.v else { return Err(TYPE) };
            s.restore(l)
        }),
        ("vmstatus", |s| {
            s.push(Obj::int(s.level as i64))?;
            s.push(Obj::int(1_000_000))?;
            s.push(Obj::int(500_000_000))
        }),
        ("vmreclaim", |s| s.pop().map(drop)),
        ("setvmthreshold", |s| s.pop().map(drop)),
        // There is one memory; what is asked for is only remembered.
        ("setglobal", |s| {
            s.global = s.pop_bool()?;
            Ok(())
        }),
        ("currentglobal", |s| s.push(Obj::bool(s.global))),
        ("gcheck", |s| {
            s.pop()?;
            s.push(Obj::bool(true))
        }),
        ("setshared", |s| s.pop().map(drop)),
        ("currentshared", |s| s.push(Obj::bool(false))),
        ("scheck", |s| {
            s.pop()?;
            s.push(Obj::bool(false))
        }),
        ("startjob", |s| {
            s.pop()?;
            s.pop()?;
            s.push(Obj::bool(false))
        }),
        ("exitserver", |s| s.pop().map(drop)),
        ("serverdict", |s| {
            let d = s.user.clone();
            s.push(Obj::lit(Val::Dict(d)))
        }),
        ("internaldict", |s| {
            s.pop()?;
            let d = s.system_dict("internaldict ");
            s.push(Obj::lit(Val::Dict(d)))
        }),
        ("bind", |s| {
            let o = s.pop()?;
            if let Val::Arr(a) = &o.v {
                bind(s, a, 0);
            }
            s.push(o)
        }),
        ("usertime", |s| s.push(Obj::int((s.steps / 1000) as i64))),
        ("realtime", |s| s.push(Obj::int((s.steps / 1000) as i64))),
        ("setuserparams", |s| s.pop().map(drop)),
        ("setsystemparams", |s| s.pop().map(drop)),
        ("currentuserparams", |s| {
            let d = s.dict();
            s.put_name(&d, "MaxFormItem", Obj::int(100_000));
            s.put_name(&d, "MaxPatternItem", Obj::int(100_000));
            s.push(Obj::lit(Val::Dict(d)))
        }),
        ("currentsystemparams", |s| {
            let d = s.dict();
            s.push(Obj::lit(Val::Dict(d)))
        }),
        ("setdevparams", |s| {
            s.pop()?;
            s.pop().map(drop)
        }),
        ("currentdevparams", |s| {
            s.pop()?;
            let d = s.dict();
            s.push(Obj::lit(Val::Dict(d)))
        }),
        ("setobjectformat", |s| s.pop().map(drop)),
        ("currentobjectformat", |s| s.push(Obj::int(0))),
        ("handleerror", |_| Ok(())),
        // Resources.
        ("defineresource", |s| {
            let kind = s.pop_name()?;
            let v = s.pop()?;
            let k = s.pop()?;
            let text = s.names.text(kind);
            if &text[..] == b"Font" {
                s.push(k)?;
                s.push(v)?;
                return super::text::define_font(s);
            }
            let key = s.key(&k)?;
            if &text[..] == b"CIDFont" {
                let n = s.n.cid_name;
                if let Some(d) = v.dict() {
                    if Ps::get(d, n).is_none() {
                        s.put(d, Key::Name(n), k.clone());
                    }
                }
            }
            let d = s.category(kind);
            s.put(&d, key, v.clone());
            s.push(v)
        }),
        ("undefineresource", |s| {
            let kind = s.pop_name()?;
            let k = s.pop()?;
            let key = s.key(&k)?;
            let d = s.category(kind);
            s.put(&d, key, Obj::null());
            d.v.borrow_mut().remove(key);
            Ok(())
        }),
        ("findresource", |s| {
            let kind = s.pop_name()?;
            let k = s.pop()?;
            let text = s.names.text(kind);
            if &text[..] == b"Font" {
                s.push(k)?;
                return super::text::find_font(s);
            }
            let v = super::resource(s, kind, &k)?.ok_or(Stop::Error("undefinedresource"))?;
            s.push(v)
        }),
        ("resourcestatus", |s| {
            let kind = s.pop_name()?;
            let k = s.pop()?;
            let text = s.names.text(kind);
            let found = if &text[..] == b"Font" {
                let key = s.key(&k)?;
                let r = s.fonts_dict.v.borrow().get(key).is_some();
                r
            } else {
                super::resource(s, kind, &k)?.is_some()
            };
            if found {
                s.push(Obj::int(1))?;
                s.push(Obj::int(0))?;
            }
            s.push(Obj::bool(found))
        }),
        ("resourceforall", |s| {
            let kind = s.pop_name()?;
            let t = s.pop_str()?;
            let p = s.pop_proc()?;
            let _ = s.pop()?;
            let text = s.names.text(kind);
            let d = if &text[..] == b"Font" { s.fonts_dict.clone() } else { s.category(kind) };
            let v: Vec<Obj> = d.v.borrow().iter().filter_map(|e| if let Key::Name(n) = e.0 { Some(n) } else { None }).map(|n| s.names.text(n)).filter(|n| n.len() <= t.len).map(|n| s.string(&n)).collect();
            s.exec.push(Frame::ForArr(View::new(v, s.level), 0, p));
            Ok(())
        }),
    ]
}

fn same(s: &Ps, a: &Obj, b: &Obj) -> bool {
    match (&a.v, &b.v) {
        // Names and texts with the same letters are the same.
        (Val::Name(n), Val::Str(t)) | (Val::Str(t), Val::Name(n)) => s.names.text(*n)[..] == t.to_vec()[..],
        _ => a.same(b),
    }
}

/// Puts operators in place of their names.
fn bind(s: &mut Ps, a: &Arr, depth: u8) {
    if depth > 60 {
        return;
    }
    for i in 0..a.len {
        let Some(o) = a.get(i) else { break };
        match &o.v {
            Val::Name(n) if o.x => {
                if let Some(v) = s.look(Key::Name(*n)).filter(|v| v.x && matches!(v.v, Val::Op(_))) {
                    s.store(a, i, vec![v]);
                }
            }
            Val::Arr(b) if o.x => bind(s, b, depth + 1),
            _ => {}
        }
    }
}

impl Ps {
    /// Puts values into an array.
    pub fn store(&mut self, a: &Arr, at: usize, v: Vec<Obj>) {
        if a.data.level.get() < self.level {
            self.undo.push(Undo::Arr(a.data.clone(), a.data.v.borrow().clone(), a.data.level.get()));
            a.data.level.set(self.level);
        }
        let mut d = a.data.v.borrow_mut();
        for (i, o) in v.into_iter().enumerate() {
            d[a.at + at + i] = o;
        }
    }

    pub fn category(&mut self, kind: Name) -> Dict {
        if let Some(d) = self.resources.get(&kind) {
            return d.clone();
        }
        let d = self.made.dict(0);
        self.resources.insert(kind, d.clone());
        d
    }

    /// A value of a dictionary by a name that is written out.
    pub fn value(&mut self, d: &Dict, k: &str) -> Option<Obj> {
        let k = self.names.get(k.as_bytes());
        Ps::get(d, k)
    }
}
