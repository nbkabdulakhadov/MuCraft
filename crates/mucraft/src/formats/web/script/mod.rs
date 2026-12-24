//! The scripts of a page: they run before it is laid out, on a tree of
//! their own that then becomes the page.

mod bind;
mod canvas;
mod dom;
mod look;

use super::tree::Load;
use super::{fonts, resolve, Places};
use crate::ecma::{key, Interp, Key, ObjRc, Str, Value, R};
use crate::formats::xml::Element;
use crate::formats::{htmltree, Flow, PagedDocument};
use crate::util::stop;
use bind::id_of;
use dom::{word, Id, Space, Tree, What, NONE};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What a script asks a server for.
#[derive(Clone, Debug, Default)]
pub struct Ask {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// What it gets.
#[derive(Clone, Debug, Default)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Where it came from at last.
    pub url: String,
}

pub type Fetch<'a> = &'a (dyn Fn(&Ask) -> Option<Reply> + Sync);

/// How the scripts of a page run, and what is waited for.
#[derive(Clone, Debug)]
pub struct Rules {
    /// The size of the window, in pixels.
    pub view: (f32, f32),
    /// When everything has to have ended.
    pub until: Instant,
    /// How long after the page is there its scripts go on, in seconds. The
    /// time passes as fast as nothing happens in it.
    pub rest: f64,
    /// Waits for all that is asked for after the page is there, not for a
    /// while only.
    pub idle: bool,
    /// An element that has to be there, an expression that has to be true,
    /// what `window.status` has to be.
    pub selector: Option<String>,
    pub expression: Option<String>,
    pub status: Option<String>,
}

impl Default for Rules {
    fn default() -> Rules {
        Rules { view: (800.0, 600.0), until: Instant::now() + Duration::from_secs(30), rest: 0.0, idle: false, selector: None, expression: None, status: None }
    }
}

/// What became of the scripts.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    /// What `console` was told: the kind (`log`, `warning`, `error`) and
    /// the text.
    pub console: Vec<(String, String)>,
    /// Failures that nobody dealt with.
    pub failures: Vec<String>,
    /// Which of the things that were waited for did not come.
    pub missing: Option<&'static str>,
    /// Why an expression could not be read.
    pub wrong: Option<String>,
}

/// A page after its scripts.
pub struct Made {
    pub html: Element,
    pub drawings: HashMap<u32, Arc<dyn PagedDocument>>,
    pub outcome: Outcome,
}

enum Message {
    Load(String, Sender<Option<Vec<u8>>>),
    Fetch(u32, Ask),
}

struct Timer {
    id: u32,
    f: Value,
    args: Vec<Value>,
    /// Milliseconds until it comes again.
    every: Option<f64>,
}

/// A page whose scripts run.
pub struct Page {
    t: RefCell<Tree>,
    protos: RefCell<HashMap<String, ObjRc>>,
    hooks: RefCell<Option<ObjRc>>,
    selectors: RefCell<HashMap<Str, Rc<Vec<super::css::Selector>>>>,
    /// Names of custom elements.
    defined: RefCell<HashSet<Str>>,
    /// How many watch the tree.
    watched: Cell<u32>,
    out: Sender<Message>,
    replies: Receiver<(u32, Option<Reply>)>,
    waiting: RefCell<HashMap<u32, Value>>,
    /// Answers that came while another was waited for.
    early: RefCell<Vec<(u32, Option<Reply>)>>,
    /// The timer that was taken away last.
    dropped: Cell<u32>,
    /// By the time they are due, in microseconds.
    timers: RefCell<BTreeMap<(u64, u32), Timer>>,
    count: Cell<u32>,
    start: Instant,
    path: String,
    view: (f32, f32),
    quirks: u8,
    flow: Flow,
    shared: Arc<fonts::Shared>,
    placed: RefCell<Option<(u64, Rc<Places>)>>,
    drawings: RefCell<HashMap<Id, canvas::Shared>>,
    /// By the text of `src`.
    pictures: RefCell<HashMap<String, Option<(super::tree::Picture, f32, f32)>>>,
    /// Rules of sheets that are no elements.
    adopted: RefCell<String>,
    outcome: RefCell<Outcome>,
    fonts: RefCell<Option<Rc<canvas::Faces>>>,
}

/// Whether a page has something to run.
pub fn has_scripts(e: &Element) -> bool {
    e.tag() == "script" || e.attrs.iter().any(|a| a.0.starts_with("on")) || e.elements().any(has_scripts)
}

/// Runs the scripts of a page; `None` when that was not possible.
#[allow(clippy::too_many_arguments)]
pub fn run(text: &str, path: &str, load: Load, fetch: Fetch, quirks: u8, flow: &Flow, rules: &Rules, shared: &Arc<fonts::Shared>) -> Option<Made> {
    let (out, asked) = channel();
    let (back, replies) = channel();
    let flag = stop::flag();
    std::thread::scope(|s| {
        let made = std::thread::Builder::new().stack_size(256 << 20).spawn_scoped(s, move || stop::with(flag, || session(text, path, out, replies, quirks, flow, rules, shared))).ok()?;
        for m in asked {
            let back = back.clone();
            s.spawn(move || match m {
                Message::Load(name, to) => drop(to.send(load(&name))),
                Message::Fetch(id, a) => drop(back.send((id, fetch(&a)))),
            });
        }
        let made = made.join().ok();
        stop::now();
        made
    })
}

#[allow(clippy::too_many_arguments)]
fn session(text: &str, path: &str, out: Sender<Message>, replies: Receiver<(u32, Option<Reply>)>, quirks: u8, flow: &Flow, rules: &Rules, shared: &Arc<fonts::Shared>) -> Made {
    let page = Rc::new(Page {
        t: RefCell::new(Tree::new()),
        protos: RefCell::default(),
        hooks: RefCell::default(),
        selectors: RefCell::default(),
        defined: RefCell::default(),
        watched: Cell::new(0),
        out,
        replies,
        waiting: RefCell::default(),
        early: RefCell::default(),
        dropped: Cell::new(0),
        timers: RefCell::default(),
        count: Cell::new(1),
        start: Instant::now(),
        path: path.into(),
        view: rules.view,
        quirks,
        flow: flow.clone(),
        shared: shared.clone(),
        placed: RefCell::default(),
        drawings: RefCell::default(),
        pictures: RefCell::default(),
        adopted: RefCell::default(),
        outcome: RefCell::default(),
        fonts: RefCell::default(),
    });
    let mut it = Interp::new();
    it.room = 200 << 20;
    it.until = Some(rules.until);
    it.most = crate::util::memory() + ROOM;
    it.outermost(|it| {
        if let Err(e) = page.set_up(it) {
            let d = it.describe(&e);
            page.outcome.borrow_mut().failures.push(d);
            return;
        }
        page.grow_all(it, text);
        page.settle(it, rules);
    });
    let html = {
        let t = page.t.borrow();
        let root = t.elements(0).next();
        root.map(|r| page.layout_of(r, false)).unwrap_or_else(|| crate::formats::html::parse_html(""))
    };
    let drawings = page.drawings.borrow().iter().map(|(i, c)| (*i, canvas::finish(c))).collect();
    let outcome = page.outcome.take();
    Made { html, drawings, outcome }
}

fn arg(a: &[Value], i: usize) -> Value {
    a.get(i).cloned().unwrap_or_default()
}

impl Page {
    fn now(&self, it: &Interp) -> f64 {
        self.start.elapsed().as_secs_f64() * 1e3 + it.ahead
    }

    fn number(&self) -> u32 {
        self.count.set(self.count.get() + 1);
        self.count.get()
    }

    /// The page as the layout takes it.
    fn layout_of(&self, root: Id, marks: bool) -> Element {
        let mut e = self.t.borrow().to_layout(root, marks);
        let more = self.adopted.borrow();
        if !more.is_empty() {
            e.children.push(crate::formats::xml::Node::Element(Element { name: "style".into(), attrs: Vec::new(), children: vec![crate::formats::xml::Node::Text(more.clone())] }));
        }
        e
    }

    /// Reads a file that the layout needs.
    fn loader(&self) -> impl Fn(&str) -> Option<Vec<u8>> + Sync + 'static {
        let out = self.out.clone();
        move |name: &str| {
            let (to, from) = channel();
            out.send(Message::Load(name.into(), to)).ok()?;
            from.recv().ok()?
        }
    }

    /// The element with an id.
    fn by_id(&self, root: Id, id: &str) -> Id {
        let t = self.t.borrow();
        let r = t.below(root).find(|e| t.of(*e).attrs.iter().any(|a| &*a.0 == "id" && *a.1 == *id)).unwrap_or(NONE);
        r
    }

    /// Makes elements what their classes say, when these are known.
    fn upgrade(self: &Rc<Self>, it: &mut Interp, i: Id) -> R<()> {
        if self.defined.borrow().is_empty() {
            return Ok(());
        }
        let l: Vec<Id> = {
            let t = self.t.borrow();
            let known = self.defined.borrow();
            Some(i).into_iter().chain(t.below(i)).filter(|k| t.is_element(*k) && known.contains(&t.of(*k).name)).collect()
        };
        for k in l {
            let w = self.wrap(k);
            self.hook(it, "upgrade", &[w])?;
        }
        Ok(())
    }

    // --- Setting up

    fn set_up(self: &Rc<Self>, it: &mut Interp) -> R<()> {
        let own = it.object();
        self.natives(it, &own);
        look::install(it, self, &own);
        canvas::install(it, self, &own);
        let f = it.eval(concat!("(function ($) {", include_str!("page.js"), "\n})"), "page.js")?;
        it.call(&f, &Value::Undef, &[own.into()])?;
        // The elements that a page has names for are variables, too.
        let g = it.global.clone();
        let window = g.borrow().proto.clone();
        if let Some(w) = window {
            let up = w.borrow().proto.clone();
            let names = crate::ecma::make(crate::ecma::Kind::Host(Rc::new(Names(self.clone()))), "WindowProperties", up);
            w.borrow_mut().proto = Some(names);
        }
        let p = self.clone();
        it.log = Some(Rc::new(move |it, _, a| p.failed(it, a[0].to_str())));
        let p = self.clone();
        it.loader = Some(Rc::new(move |it, name, from| {
            let h = p.hook(it, "module", &[name.into(), from.into()]).map_err(|e| e.to_str())?;
            let url = h.to_str();
            if it.modules.contains_key(&url) {
                return Ok((url, String::new()));
            }
            let r = p.read(&url).ok_or_else(|| format!("Failed to fetch dynamically imported module: {url}"))?;
            Ok((url, crate::formats::html::decode(&r.body)))
        }));
        Ok(())
    }

    /// Notes a failure that nobody dealt with.
    fn failed(self: &Rc<Self>, _: &mut Interp, text: String) {
        self.outcome.borrow_mut().failures.push(text);
    }

    /// Gets something and waits for it.
    fn read(&self, url: &str) -> Option<Reply> {
        let id = self.number();
        self.out.send(Message::Fetch(id, Ask { method: "GET".into(), url: url.into(), ..Ask::default() })).ok()?;
        let mut early = Vec::new();
        let r = loop {
            let (i, r) = self.replies.recv().ok()?;
            if i == id {
                break r;
            }
            early.push((i, r));
        };
        self.early.borrow_mut().extend(early);
        r.filter(|r| r.status < 400)
    }

    fn natives(self: &Rc<Self>, it: &mut Interp, own: &ObjRc) {
        macro_rules! f {
            ($name:literal, |$it:ident, $p:ident, $a:ident| $body:expr) => {{
                let page = self.clone();
                it.method(own, $name, 0, move |$it, _, $a| {
                    let $p = &page;
                    $body
                });
            }};
        }
        f!("install", |it, p, a| {
            let kinds = arg(a, 0);
            if let Some(o) = kinds.as_obj() {
                for k in it.own_keys(o)? {
                    let c = it.get(&kinds, k)?;
                    if let Some(x) = it.get(&c, key::PROTOTYPE)?.as_obj() {
                        p.protos.borrow_mut().insert(k.text().to_string(), x.clone());
                    }
                }
            }
            *p.hooks.borrow_mut() = arg(a, 1).as_obj().cloned();
            bind::install(it, p, &kinds)?;
            Ok(p.wrap(0))
        });
        f!("create", |it, p, a| {
            let name = it.to_text(&arg(a, 0))?;
            let name = if str::bytes(&name).any(|b| b.is_ascii_uppercase()) { word(&name.to_ascii_lowercase()) } else { word(&name) };
            if name.is_empty() || !name.starts_with(|c: char| c.is_alphabetic() || c == '_') || name.contains(['<', '>', ' ', '/']) {
                return Err(p.fail(it, "InvalidCharacterError", &format!("Failed to execute 'createElement' on 'Document': The tag name provided ('{name}') is not a valid name.")));
            }
            let i = p.t.borrow_mut().element(Space::Html, name);
            Ok(p.wrap(i))
        });
        f!("createNS", |it, p, a| {
            let space = match &*it.to_text(&arg(a, 0))? {
                "http://www.w3.org/1999/xhtml" => Space::Html,
                "http://www.w3.org/2000/svg" => Space::Svg,
                "http://www.w3.org/1998/Math/MathML" => Space::Math,
                _ => Space::Other,
            };
            let name = word(&it.to_text(&arg(a, 1))?);
            let i = p.t.borrow_mut().element(space, name);
            Ok(p.wrap(i))
        });
        f!("text", |it, p, a| {
            let s = it.to_text(&arg(a, 0))?;
            let i = p.t.borrow_mut().text(s);
            Ok(p.wrap(i))
        });
        // A comment, a fragment, a document, a document type.
        f!("make", |it, p, a| {
            let (what, name) = match &*it.to_text(&arg(a, 0))? {
                "comment" => (What::Comment, "#comment".into()),
                "fragment" => (What::Fragment, "#document-fragment".into()),
                "document" => (What::Document, "#document".into()),
                _ => (What::Doctype, it.to_text(&arg(a, 1))?),
            };
            let s = it.to_text(&arg(a, 1))?;
            let i = {
                let mut t = p.t.borrow_mut();
                let i = t.make(what, Space::Other, word(&name));
                if what == What::Comment {
                    t.at(i).text = s;
                }
                i
            };
            Ok(p.wrap(i))
        });
        // Fills a document that a script made with what a text says.
        f!("fill", |it, p, a| {
            let (Some(d), s) = (id_of(&arg(a, 0)), it.to_text(&arg(a, 1))?) else { return Ok(Value::Undef) };
            let slots = htmltree::parts(&s);
            fn all(t: &mut Tree, slots: &[htmltree::Slot], i: usize, parent: Id) {
                let n = t.from_part(&slots[i], parent);
                t.at(n).done = true;
                t.link(parent, n, NONE);
                let to = if t.is(n, "template") { t.of(n).inner } else { n };
                slots[i].kids.iter().for_each(|k| all(t, slots, *k, to));
            }
            all(&mut p.t.borrow_mut(), &slots, 0, d);
            Ok(Value::Undef)
        });
        f!("inner", |_it, p, a| {
            let i = id_of(&arg(a, 0)).map_or(NONE, |i| p.t.borrow().of(i).inner);
            Ok(p.wrap(i))
        });
        f!("host", |_it, p, a| {
            let i = id_of(&arg(a, 0)).map_or(NONE, |i| p.t.borrow().of(i).host);
            Ok(p.wrap(i))
        });
        f!("shadow", |_it, p, a| {
            let Some(i) = id_of(&arg(a, 0)) else { return Ok(Value::Null) };
            let f = {
                let mut t = p.t.borrow_mut();
                let f = t.make(What::Fragment, Space::Other, word("#document-fragment"));
                (t.at(f).host, t.at(i).inner) = (i, f);
                t.version += 1;
                f
            };
            Ok(p.wrap(f))
        });
        f!("given", |it, p, a| {
            let Some(i) = id_of(&arg(a, 0)) else { return Ok(Value::Null) };
            let l = {
                let t = p.t.borrow();
                let owner = t.of(t.root(i)).host;
                if owner == NONE { Vec::new() } else { t.given(owner, t.attr(i, "name").map_or("", |n| n)) }
            };
            Ok(p.list(it, l, "NodeList"))
        });
        f!("defined", |it, p, a| {
            let n = it.to_text(&arg(a, 0))?;
            p.defined.borrow_mut().insert(n);
            Ok(Value::Undef)
        });
        // Marks an element as one that needs nothing more, or asks.
        f!("done", |_it, p, a| {
            let Some(i) = id_of(&arg(a, 0)) else { return Ok(false.into()) };
            let old = p.t.borrow().of(i).done;
            if let Some(v) = a.get(1) {
                p.t.borrow_mut().at(i).done = v.truthy();
            }
            Ok(old.into())
        });
        f!("watch", |_it, p, a| {
            p.watched.set((p.watched.get() as f64 + arg(a, 0).to_num()).max(0.0) as u32);
            Ok(Value::Undef)
        });
        f!("value", |_it, p, a| Ok(id_of(&arg(a, 0)).and_then(|i| p.t.borrow().of(i).value.clone()).into()));
        f!("setValue", |it, p, a| {
            let v = if arg(a, 1).is_nullish() { None } else { Some(it.to_text(&arg(a, 1))?) };
            if let Some(i) = id_of(&arg(a, 0)) {
                let mut t = p.t.borrow_mut();
                t.version += 1;
                t.at(i).value = v;
            }
            Ok(Value::Undef)
        });
        f!("on", |_it, p, a| Ok(id_of(&arg(a, 0)).is_some_and(|i| p.t.borrow().ticked(i)).into()));
        f!("setOn", |_it, p, a| {
            if let Some(i) = id_of(&arg(a, 0)) {
                let mut t = p.t.borrow_mut();
                t.version += 1;
                t.at(i).on = if arg(a, 1).is_nullish() { None } else { Some(arg(a, 1).truthy()) };
            }
            Ok(Value::Undef)
        });
        f!("adopted", |it, p, a| {
            *p.adopted.borrow_mut() = it.to_text(&arg(a, 0))?.to_string();
            p.t.borrow_mut().version += 1;
            Ok(Value::Undef)
        });
        // --- Time
        f!("now", |it, p, _a| Ok(p.now(it).into()));
        f!("timer", |it, p, a| {
            let ms = it.to_number(&arg(a, 1))?;
            let ms = if ms.is_finite() { ms.clamp(0.0, 1e12) } else { 0.0 };
            let id = p.number();
            let every = arg(a, 2).truthy().then(|| ms.max(4.0));
            p.add_timer(it, ms, Timer { id, f: arg(a, 0), args: a.get(3..).unwrap_or(&[]).to_vec(), every });
            Ok((id as f64).into())
        });
        f!("frame", |it, p, a| {
            let id = p.number();
            let now = p.now(it);
            let next = ((now / FRAME).floor() + 1.0) * FRAME;
            p.timers.borrow_mut().insert(((next * 1e3) as u64, id), Timer { id, f: arg(a, 0), args: vec![next.into()], every: None });
            Ok((id as f64).into())
        });
        f!("clear", |_it, p, a| {
            let id = arg(a, 0).to_num();
            p.timers.borrow_mut().retain(|_, t| t.id as f64 != id);
            p.dropped.set(id as u32);
            Ok(Value::Undef)
        });
        // --- Files
        f!("ask", |it, p, a| {
            let mut headers = Vec::new();
            for h in it.list(&arg(a, 2))? {
                headers.push((it.elem(&h, &0.0.into())?.to_str(), it.elem(&h, &1.0.into())?.to_str()));
            }
            let body = match &arg(a, 3) {
                v if v.is_nullish() => Vec::new(),
                v => match Interp::bytes_of(v) {
                    Some(b) => b,
                    None => it.to_text(v)?.as_bytes().to_vec(),
                },
            };
            let ask = Ask { method: arg(a, 0).to_str(), url: arg(a, 1).to_str(), headers, body };
            let id = p.number();
            p.waiting.borrow_mut().insert(id, arg(a, 4));
            if p.out.send(Message::Fetch(id, ask)).is_err() {
                p.waiting.borrow_mut().remove(&id);
            }
            Ok((id as f64).into())
        });
        f!("read", |it, p, a| {
            let r = p.read(&arg(a, 0).to_str());
            Ok(r.map(|r| p.reply(it, r)).into())
        });
        f!("exec", |it, p, a| {
            let (text, name) = (arg(a, 0).to_str(), arg(a, 1).to_str());
            p.exec(it, &text, &name);
            Ok(Value::Undef)
        });
        f!("module", |it, _p, a| it.run_module_text(&arg(a, 0).to_str(), &arg(a, 1).to_str()).map(Value::from));
        f!("measure", |_it, _p, a| {
            let Some(b) = Interp::bytes_of(&arg(a, 0)) else { return Ok(Value::Null) };
            Ok(look::picture_size(&b).map_or(Value::Null, |(w, h)| _it.array(vec![(w as f64).into(), (h as f64).into()])))
        });
        f!("utf8", |it, _p, a| {
            let s = it.to_text(&arg(a, 0))?.whole();
            let n = s.len();
            Ok(it.typed_on(Rc::new(RefCell::new(s.into_bytes())), 0, n, crate::ecma::Elem::U8))
        });
        f!("decode", |_it, _p, a| Ok(Interp::bytes_of(&arg(a, 0)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default().into()));
        f!("console", |it, p, a| {
            let level = arg(a, 0).to_str();
            let text = look::told(it, a.get(1..).unwrap_or(&[]));
            let mut o = p.outcome.borrow_mut();
            if o.console.len() < 10_000 {
                o.console.push((level, text));
            }
            Ok(Value::Undef)
        });
        f!("failed", |it, p, a| {
            let d = it.describe(&arg(a, 0));
            p.failed(it, d);
            Ok(Value::Undef)
        });
        f!("jobs", |it, _p, _a| {
            it.run_jobs();
            Ok(Value::Undef)
        });
        for (n, v) in [("path", Value::from(self.path.as_str())), ("width", (self.view.0 as f64).into()), ("height", (self.view.1 as f64).into()), ("quirks", (self.quirks > 1).into())] {
            own.borrow_mut().props.put(Key::from(n), 7, v);
        }
    }

    fn add_timer(&self, it: &Interp, ms: f64, t: Timer) {
        let at = ((self.now(it) + ms) * 1e3) as u64;
        // Those of the same time run as they came.
        self.timers.borrow_mut().insert((at, if t.every.is_some() { self.number() } else { t.id }), t);
    }

    /// Runs a script; its failures go to the window.
    fn exec(self: &Rc<Self>, it: &mut Interp, text: &str, name: &str) {
        if let Err(e) = it.run_script(text, name, false) {
            self.uncaught(it, e);
        }
    }

    fn uncaught(self: &Rc<Self>, it: &mut Interp, e: Value) {
        if self.hook(it, "uncaught", std::slice::from_ref(&e)).is_err() {
            let d = it.describe(&e);
            self.failed(it, d);
        }
    }

    fn reply(self: &Rc<Self>, it: &mut Interp, r: Reply) -> Value {
        let headers = r.headers.iter().map(|(k, v)| it.array(vec![k.as_str().into(), v.as_str().into()])).collect();
        let l = vec![(r.status as f64).into(), it.array(headers), it.buffer(Rc::new(RefCell::new(r.body))), r.url.into()];
        it.array(l)
    }

    // --- The text of the page

    /// Builds the tree as the text is read, and runs scripts where they are.
    fn grow_all(self: &Rc<Self>, it: &mut Interp, text: &str) {
        let slots = htmltree::parts(text);
        if let Some(d) = text.trim_start_matches('\u{FEFF}').trim_start().get(..9).filter(|d| d.eq_ignore_ascii_case("<!doctype")) {
            let _ = d;
            let mut t = self.t.borrow_mut();
            let i = t.make(What::Doctype, Space::Other, word("html"));
            t.link(0, i, NONE);
        }
        self.grow(it, &slots, 0, 0);
        if let Err(e) = self.hook(it, "ended", &[]) {
            self.uncaught(it, e);
        }
        it.run_jobs();
    }

    fn grow(self: &Rc<Self>, it: &mut Interp, slots: &[htmltree::Slot], i: usize, parent: Id) {
        let n = {
            let mut t = self.t.borrow_mut();
            let n = t.from_part(&slots[i], parent);
            t.link(parent, n, NONE);
            n
        };
        let to = { let t = self.t.borrow(); if t.is(n, "template") { t.of(n).inner } else { n } };
        for k in &slots[i].kids {
            self.grow(it, slots, *k, to);
        }
        let (script, custom) = {
            let t = self.t.borrow();
            let e = t.of(n);
            (e.what == What::Element && &*e.name == "script" && !e.done, e.what == What::Element && !self.defined.borrow().is_empty() && self.defined.borrow().contains(&e.name))
        };
        if (script || custom) && !it.stopped {
            let w = self.wrap(n);
            if let Err(e) = self.hook(it, if script { "parsed" } else { "came" }, &[w]) {
                self.uncaught(it, e);
            }
            it.run_jobs();
        }
    }

    // --- Time

    /// Runs one thing that is due: an answer, or a timer. Without one it
    /// waits, or lets the time pass until `limit`. `false` when there is
    /// nothing more.
    fn turn(self: &Rc<Self>, it: &mut Interp, limit: f64, until: Instant) -> bool {
        stop::now();
        it.run_jobs();
        for e in it.take_unheard() {
            if self.hook(it, "unheard", std::slice::from_ref(&e)).is_err() {
                let d = it.describe(&e);
                self.failed(it, d);
            }
        }
        if it.stopped || Instant::now() >= until {
            return false;
        }
        let early = self.early.borrow_mut().pop();
        if let Some((i, r)) = early.or_else(|| self.replies.try_recv().ok()) {
            self.deliver(it, i, r);
            return true;
        }
        let now = self.now(it);
        let next = self.timers.borrow().first_key_value().map(|(k, _)| k.0 as f64 / 1e3);
        let open = !self.waiting.borrow().is_empty();
        match next {
            Some(t) if t <= now => {}
            Some(t) if !open => {
                if t > limit {
                    return false;
                }
                it.ahead += t - now;
            }
            _ if open => {
                // Time passes as it does while something is on its way.
                let left = until.saturating_duration_since(Instant::now());
                if now >= limit {
                    return false;
                }
                let end = next.map_or(limit, |t| t.min(limit));
                // Now and then it is asked whether to go on.
                let wait = left.min(Duration::from_secs_f64((end - now) / 1e3)).min(Duration::from_millis(100));
                match self.replies.recv_timeout(wait) {
                    Ok((i, r)) => self.deliver(it, i, r),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => self.waiting.borrow_mut().clear(),
                }
                return true;
            }
            _ => return false,
        }
        let t = self.timers.borrow_mut().pop_first();
        if let Some((_, t)) = t {
            self.dropped.set(0);
            let f = t.f.clone();
            let r = if f.is_callable() { it.call(&f, &Value::Undef, &t.args) } else { let s = f.to_str(); it.run_script(&s, "timer", false) };
            if let Err(e) = r {
                self.uncaught(it, e);
            }
            if let (Some(ms), true) = (t.every, self.dropped.get() != t.id) {
                self.add_timer(it, ms, t);
            }
        }
        true
    }

    fn deliver(self: &Rc<Self>, it: &mut Interp, i: u32, r: Option<Reply>) {
        let f = self.waiting.borrow_mut().remove(&i);
        if let Some(f) = f {
            let v = r.map(|r| self.reply(it, r)).into();
            if let Err(e) = it.call(&f, &Value::Undef, &[v]) {
                self.uncaught(it, e);
            }
        }
    }

    /// Goes on until the page is there and what is waited for has come.
    fn settle(self: &Rc<Self>, it: &mut Interp, rules: &Rules) {
        let until = rules.until;
        let flag = |it: &mut Interp| self.hook(it, "loaded", &[]).is_ok_and(|v| v.truthy());
        // Until everything that the page names is there.
        let most = self.now(it) + 1e3 * until.saturating_duration_since(Instant::now()).as_secs_f64();
        while !flag(it) {
            if !self.turn(it, most, until) {
                break;
            }
        }
        // Then what it does by itself.
        let mut quiet = self.now(it) + REST;
        let most = self.now(it) + if rules.idle { LONGEST } else { SHORT };
        loop {
            let open = !self.waiting.borrow().is_empty();
            if !self.turn(it, quiet.min(most), until) || self.now(it) > most {
                break;
            }
            if open {
                quiet = self.now(it) + REST;
            } else if self.now(it) > quiet {
                break;
            }
        }
        // What is waited for by name.
        let expression = match &rules.expression {
            None => None,
            Some(e) => match it.function_of("", &format!("return ({e}\n)"), "function") {
                Ok(f) => Some(f),
                Err(w) => {
                    let d = it.describe(&w);
                    self.outcome.borrow_mut().wrong = Some(d);
                    return;
                }
            },
        };
        let check = |it: &mut Interp| -> Option<&'static str> {
            if let Some(s) = &rules.status {
                let g: Value = it.global.clone().into();
                if it.get(&g, "status".into()).map(|v| v.to_str()).ok().as_ref() != Some(s) {
                    return Some("status");
                }
            }
            if let Some(f) = &expression {
                let v = it.call(f, &Value::Undef, &[]);
                it.run_jobs();
                match v {
                    Ok(v) if v.truthy() => {}
                    _ => return Some("expression"),
                }
            }
            if let Some(s) = &rules.selector {
                let l = self.selectors(it, &s.as_str().into());
                match l {
                    Err(e) => {
                        let d = it.describe(&e);
                        self.outcome.borrow_mut().wrong = Some(d);
                        return Some("selector");
                    }
                    Ok(l) => {
                        let found = self.t.borrow().find(0, &l, false);
                        let places = self.places();
                        if !found.iter().any(|e| places.spots.get(e).is_some_and(|s| s.flat.width() > 0.0 && s.flat.height() > 0.0)) {
                            return Some("selector");
                        }
                    }
                }
            }
            None
        };
        let end = self.now(it) + 1e3 * until.saturating_duration_since(Instant::now()).as_secs_f64();
        loop {
            it.run_jobs();
            let m = check(it);
            self.outcome.borrow_mut().missing = m;
            if m.is_none() || self.outcome.borrow().wrong.is_some() || !self.turn(it, end, until) {
                break;
            }
        }
        if rules.rest > 0.0 {
            let end = self.now(it) + rules.rest * 1e3;
            while self.now(it) < end && self.turn(it, end, until) {}
        }
    }
}

/// How much memory the scripts of a page may take, in bytes.
const ROOM: usize = 1 << 30;
/// How long a picture on the screen stays, in milliseconds.
const FRAME: f64 = 1000.0 / 60.0;
/// How long scripts go on after the last file came.
const REST: f64 = 2000.0;
/// How long it is waited for what pages ask for later.
const LONGEST: f64 = 20_000.0;
const SHORT: f64 = 5000.0;

/// Elements by their ids, as variables of the window.
struct Names(Rc<Page>);

impl crate::ecma::Host for Names {
    fn get(&self, _: &mut Interp, _: &Value, k: Key) -> R<Option<Value>> {
        if k.is_symbol() || k.as_index().is_some() {
            return Ok(None);
        }
        let i = self.0.by_id(0, &k.text());
        Ok((i != NONE).then(|| self.0.wrap(i)))
    }
}

/// A full address, as the page sees it.
pub fn whole(base: &str, href: &str) -> String {
    resolve(base, href)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::web::open_live;

    fn open(html: &str, rules: Rules) -> (crate::formats::web::WebDocument, Outcome) {
        let load = |n: &str| -> Option<Vec<u8>> {
            Some(match n {
                "lib.js" => b"export const hi = n => 'hi ' + n; export default ' default ';".to_vec(),
                "two.js" => b"export const two = 'two';".to_vec(),
                "defer.js" => b"out.push('deferred');".to_vec(),
                "data.json" => b"{\"n\": 7}".to_vec(),
                _ => return None,
            })
        };
        let fetch = |a: &Ask| load(&a.url).map(|body| Reply { status: 200, headers: Vec::new(), body, url: a.url.clone() });
        open_live(html.as_bytes(), "index.html", &load, &fetch, &Flow::default(), &rules, &|_| {})
    }

    fn text(d: &crate::formats::web::WebDocument) -> String {
        d.page_text(0).split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn pages_with_scripts() {
        let (d, o) = open(include_str!("tests.html"), Rules { rest: 6.0, ..Rules::default() });
        assert_eq!((o.console, o.failures), (vec![("log".to_string(), "end".to_string())], Vec::new()));
        let t = text(&d);
        for want in ["Hello bold", "3 & more", "[slotted]", "hi module default file:///index.html two deferred content", "load complete vnull2 connected", "fetched7", "none", " 19 "] {
            assert!(t.contains(want), "{want}: {t}");
        }
    }

    #[test]
    fn what_is_waited_for() {
        let late = "<p id=p>no</p><script>setTimeout(() => { p.textContent = 'yes'; p.id = 'q'; window.ok = 1; status = 'go' }, 9000)</script>";
        assert_eq!(text(&open(late, Rules::default()).0), "no");
        let s = |s: &str| Some(s.to_string());
        for r in [Rules { rest: 10.0, ..Rules::default() }, Rules { selector: s("#q"), ..Rules::default() }, Rules { expression: s("window.ok === 1"), ..Rules::default() }, Rules { status: s("go"), ..Rules::default() }] {
            let (d, o) = open(late, r.clone());
            assert_eq!((&text(&d)[..], o.missing, o.wrong), ("yes", None, None), "{r:?}");
        }
        assert_eq!(open(late, Rules { selector: s("#never"), ..Rules::default() }).1.missing, Some("selector"));
        assert_eq!(open("<p>x", Rules { expression: s("1 > 2"), ..Rules::default() }).1.missing, Some("expression"));
        assert_eq!(open("<p>x", Rules { status: s("ready"), ..Rules::default() }).1.missing, Some("status"));
        assert!(open("<p>x", Rules { expression: s("1 +"), ..Rules::default() }).1.wrong.is_some_and(|w| w.starts_with("SyntaxError")));
        let o = open("<script>console.warn('a', { b: [1] }); Promise.reject(new TypeError('lost')); nothing()</script>", Rules::default()).1;
        assert_eq!(o.console.len(), 1);
        assert!(o.console[0].0 == "warning" && o.console[0].1.starts_with("a "), "{:?}", o.console);
        assert!(o.failures.len() == 2 && o.failures[0].starts_with("ReferenceError: nothing") && o.failures[1].starts_with("TypeError: lost"), "{:?}", o.failures);
    }

    /// What is drawn on a canvas stays as sharp as the rest of the page.
    #[test]
    fn canvases_are_drawings() {
        let html = "<canvas id=c width=100 height=100></canvas><script>const x = c.getContext('2d'); x.scale(2, 2); x.fillStyle = 'rgb(1 2 3)'; x.fillRect(0, 0, 20, 10); x.fillText('abc', 0, 30); x.fillStyle = 'red'; x.fillRect(0, 0, 50, 50); x.clearRect(0, 0, 50, 50); x.fillRect(5, 5, 10, 10); x.fillText('de', 0, 30)</script>";
        let (d, o) = open(html, Rules::default());
        assert!(o.failures.is_empty(), "{:?}", o.failures);
        let t = crate::output::trace::page(&crate::formats::AnyDocument::Other(Box::new(d)), 0).unwrap();
        assert!(t.contains("fill_path") && t.contains("unicode=\"d\"") && !t.contains("unicode=\"a\"") && !t.contains("image"), "{t}");
    }

    /// None of these takes the program down with it.
    #[test]
    fn hostile_pages() {
        let soon = || Rules { until: Instant::now() + Duration::from_secs(1), ..Rules::default() };
        for s in [
            "for (;;);",
            "function f() { f() } try { f() } catch (e) { p.textContent = 'fine' }",
            "let e = p; for (let i = 0; i < 5000; i++) { const d = document.createElement('div'); e.append(d); e = d }",
            "let l = null; for (let i = 0; i < 1e5; i++) l = { l }; l = null",
            "const f = () => Promise.resolve().then(f); f()",
            "p.addEventListener('x', () => p.dispatchEvent(new Event('x'))); p.dispatchEvent(new Event('x'))",
            "document.documentElement.remove(); document.write('x')",
            "const h = p.attachShadow({ mode: 'open' }); h.innerHTML = '<slot><slot></slot></slot>'; p.append(document.createElement('slot')); p.offsetHeight",
            "document.body.innerHTML = '<b>'.repeat(5000)",
            "setInterval(() => p.textContent += '.', 0)",
        ] {
            open(&format!("<p id=p>x</p><script>{s}</script>"), soon());
        }
    }
}
