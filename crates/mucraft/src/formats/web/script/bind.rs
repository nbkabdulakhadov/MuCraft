//! What scripts call to read and change the tree of their page.

use super::dom::{word, Id, Space, What, NONE};
use super::Page;
use crate::ecma::{key, make, Host, Interp, Key, Kind, ObjRc, Str, Value, R};
use crate::formats::web::css::{self, Selector, Simple};
use std::cell::RefCell;
use std::rc::Rc;

/// Which node an object is.
pub struct Nid(pub Id);

pub fn id_of(v: &Value) -> Option<Id> {
    match &v.as_obj()?.borrow().kind {
        Kind::Own(a) => a.downcast_ref::<Nid>().map(|n| n.0),
        _ => None,
    }
}

type Get = fn(&mut Interp, &Rc<Page>, Id) -> R;
type Set = fn(&mut Interp, &Rc<Page>, Id, &Value) -> R<()>;
type Call = fn(&mut Interp, &Rc<Page>, Id, &[Value]) -> R;

/// Gives a kind of object what its nodes can do.
struct Bind<'a> {
    it: &'a Interp,
    page: &'a Rc<Page>,
    to: &'a ObjRc,
}

fn this_id(it: &mut Interp, v: &Value) -> R<Id> {
    id_of(v).ok_or_else(|| it.type_error("Illegal invocation"))
}

impl Bind<'_> {
    fn m(&self, name: &str, len: usize, f: Call) {
        let p = self.page.clone();
        self.it.method(self.to, name, len, move |it, this, a| {
            let i = this_id(it, this)?;
            f(it, &p, i, a)
        });
    }

    fn g(&self, name: &str, get: Get) {
        self.gs(name, get, None);
    }

    fn gs(&self, name: &str, get: Get, set: Option<Set>) {
        let p = self.page.clone();
        let g = self.it.native(name, 0, move |it, this, _| {
            let i = this_id(it, this)?;
            get(it, &p, i)
        });
        let s = set.map(|set| {
            let p = self.page.clone();
            self.it.native(name, 1, move |it, this, a| {
                let i = this_id(it, this)?;
                set(it, &p, i, a.first().unwrap_or(&Value::Undef))?;
                Ok(Value::Undef)
            })
        });
        self.to.borrow_mut().props.put(Key::from(name), crate::ecma::LIST | crate::ecma::CHANGE, Value::Pair(Rc::new((g.into(), s.into()))));
    }
}

fn arg(a: &[Value], i: usize) -> Value {
    a.get(i).cloned().unwrap_or_default()
}

fn node_arg(it: &mut Interp, a: &[Value], i: usize, what: &str) -> R<Id> {
    match a.get(i).and_then(id_of) {
        Some(i) => Ok(i),
        None => Err(it.type_error(&format!("Failed to execute '{what}' on 'Node': parameter {} is not of type 'Node'.", i + 1))),
    }
}

/// `null` or nothing as no text.
fn text_or_empty(it: &mut Interp, v: &Value) -> R<Str> {
    if matches!(v, Value::Null) { Ok("".into()) } else { it.to_text(v) }
}

impl Page {
    /// The object that scripts have for a node.
    pub fn wrap(self: &Rc<Self>, i: Id) -> Value {
        if i == NONE {
            return Value::Null;
        }
        if let Some(w) = &self.t.borrow().of(i).wrap {
            return w.clone().into();
        }
        let proto = self.proto_of(i);
        let o = make(Kind::Own(Rc::new(Nid(i))), "Object", proto);
        self.t.borrow_mut().at(i).wrap = Some(o.clone());
        o.into()
    }

    pub fn list(self: &Rc<Self>, it: &Interp, l: Vec<Id>, class: &str) -> Value {
        let v = it.array(l.into_iter().map(|i| self.wrap(i)).collect());
        if let (Some(o), Some(p)) = (v.as_obj(), self.protos.borrow().get(class)) {
            o.borrow_mut().proto = Some(p.clone());
        }
        v
    }

    fn proto_of(&self, i: Id) -> Option<ObjRc> {
        let t = self.t.borrow();
        let n = t.of(i);
        let name = match n.what {
            What::Text => "Text",
            What::Comment => "Comment",
            What::Document => "HTMLDocument",
            What::Doctype => "DocumentType",
            What::Fragment => if n.host != NONE { "ShadowRoot" } else { "DocumentFragment" },
            What::Element => match n.space {
                Space::Html => class_of(&n.name),
                Space::Svg => match &*n.name {
                    "svg" => "SVGSVGElement",
                    "path" => "SVGPathElement",
                    "text" | "tspan" | "textPath" => "SVGTextContentElement",
                    "g" | "rect" | "circle" | "line" | "ellipse" | "polygon" | "polyline" | "use" | "image" | "a" | "switch" | "foreignObject" | "defs" => "SVGGraphicsElement",
                    _ => "SVGElement",
                },
                Space::Math => "MathMLElement",
                Space::Other => "Element",
            },
        };
        self.protos.borrow().get(name).cloned()
    }

    /// Calls what the page's own script has under a name.
    pub fn hook(&self, it: &mut Interp, name: &str, a: &[Value]) -> R {
        let f = self.hooks.borrow().clone();
        let Some(h) = f else { return Ok(Value::Undef) };
        let f = it.get(&h.into(), Key::from(name))?;
        if f.is_callable() { it.call(&f, &Value::Undef, a) } else { Ok(Value::Undef) }
    }

    pub fn fail(&self, it: &mut Interp, name: &str, message: &str) -> Value {
        match self.hook(it, "error", &[message.into(), name.into()]) {
            Ok(v) if !v.is_undef() => v,
            _ => it.type_error(message),
        }
    }

    /// Selectors, or the failure that they are none.
    pub fn selectors(&self, it: &mut Interp, s: &Str) -> R<Rc<Vec<Selector>>> {
        if let Some(l) = self.selectors.borrow().get(s) {
            return Ok(l.clone());
        }
        fn odd(l: &[Selector]) -> bool {
            l.iter().any(|s| s.parts.iter().any(|p| p.0.iter().any(|s| match s {
                Simple::Never => true,
                Simple::Is(l) | Simple::Not(l) | Simple::Where(l) => odd(l),
                _ => false,
            })))
        }
        let text = s.replace(":scope", "[mucraft-scope]");
        let l = css::selectors(&text);
        let known = [":hover", ":focus", ":active", ":visited", ":target", ":invalid", ":valid", ":required", ":optional", ":placeholder-shown", ":indeterminate", ":read-only", ":autofill", ":fullscreen", ":default", ":in-range", ":out-of-range", ":open", ":popover-open", ":modal"];
        let count = css::parts(&text, ',').len();
        if l.len() != count || odd(&l) && !known.iter().any(|k| text.contains(k)) {
            return Err(self.fail(it, "SyntaxError", &format!("'{s}' is not a valid selector.")));
        }
        let l = Rc::new(l);
        self.selectors.borrow_mut().insert(s.clone(), l.clone());
        Ok(l)
    }

    // --- Changes

    /// Tells those who watch of new and lost children.
    fn told(self: &Rc<Self>, it: &mut Interp, parent: Id, added: Vec<Id>, removed: Vec<Id>, prev: Id, next: Id) -> R<()> {
        if self.watched.get() == 0 {
            return Ok(());
        }
        let (a, r) = (self.list(it, added, "NodeList"), self.list(it, removed, "NodeList"));
        let (p, x, y) = (self.wrap(parent), self.wrap(prev), self.wrap(next));
        self.hook(it, "children", &[p, a, r, x, y])?;
        Ok(())
    }

    /// Nodes that do something when they come into the document or leave
    /// it.
    fn lively(&self, i: Id, coming: bool) -> Vec<Id> {
        let t = self.t.borrow();
        let custom = !self.defined.borrow().is_empty();
        let test = |k: Id| {
            let n = t.of(k);
            n.what == What::Element && if n.space == Space::Html { custom && n.name.contains('-') || coming && (matches!(&*n.name, "script" if !n.done) || matches!(&*n.name, "link" | "iframe")) } else { coming && &*n.name == "script" && !n.done }
        };
        let mut out: Vec<Id> = Some(i).into_iter().chain(t.below(i)).filter(|k| test(*k)).collect();
        // What inner trees have, too.
        for k in Some(i).into_iter().chain(t.below(i)) {
            let n = t.of(k);
            if n.inner != NONE && !t.is(k, "template") {
                out.extend(t.below(n.inner).filter(|k| test(*k)));
            }
        }
        out
    }

    pub fn remove(self: &Rc<Self>, it: &mut Interp, i: Id, tell: bool) -> R<()> {
        let (parent, prev, next, seen) = {
            let t = self.t.borrow();
            let n = t.of(i);
            (n.parent, n.prev, n.next, !self.defined.borrow().is_empty() && t.is_seen(i))
        };
        if parent == NONE {
            return Ok(());
        }
        let lively = if seen { self.lively(i, false) } else { Vec::new() };
        self.t.borrow_mut().unlink(i);
        if tell {
            self.told(it, parent, Vec::new(), vec![i], prev, next)?;
        }
        for l in lively {
            let w = self.wrap(l);
            self.hook(it, "left", &[w])?;
        }
        Ok(())
    }

    pub fn insert(self: &Rc<Self>, it: &mut Interp, parent: Id, i: Id, before: Id) -> R<()> {
        if self.t.borrow().n.len() > MOST {
            it.stopped = true;
        }
        let kids = {
            let t = self.t.borrow();
            let (p, n) = (t.of(parent), t.of(i));
            if !matches!(p.what, What::Element | What::Document | What::Fragment) || i == parent || (n.first != NONE || n.inner != NONE) && t.holds(i, parent) || matches!(n.what, What::Document) {
                drop(t);
                return Err(self.fail(it, "HierarchyRequestError", "Failed to execute 'appendChild' on 'Node': The new child element contains the parent."));
            }
            if before != NONE && t.of(before).parent != parent {
                drop(t);
                return Err(self.fail(it, "NotFoundError", "Failed to execute 'insertBefore' on 'Node': The node before which the new node is to be inserted is not a child of this node."));
            }
            if n.what == What::Fragment { t.kids(i).collect() } else { vec![i] }
        };
        let before = if before == i { self.t.borrow().of(i).next } else { before };
        let whole = kids.first() == Some(&i);
        for &k in &kids {
            self.remove(it, k, whole)?;
        }
        if kids.is_empty() {
            return Ok(());
        }
        if !whole {
            self.told(it, i, Vec::new(), kids.clone(), NONE, NONE)?;
        }
        let prev = {
            let mut t = self.t.borrow_mut();
            let prev = if before == NONE { t.of(parent).last } else { t.of(before).prev };
            kids.iter().for_each(|k| t.link(parent, *k, before));
            prev
        };
        self.told(it, parent, kids.clone(), Vec::new(), prev, before)?;
        self.came(it, &kids)
    }

    /// Wakes what has come into the document.
    pub fn came(self: &Rc<Self>, it: &mut Interp, kids: &[Id]) -> R<()> {
        if !kids.first().is_some_and(|k| self.t.borrow().is_seen(*k)) {
            return Ok(());
        }
        let lively: Vec<Id> = kids.iter().flat_map(|k| self.lively(*k, true)).collect();
        for l in lively {
            if self.t.borrow().is_seen(l) {
                let w = self.wrap(l);
                self.hook(it, "came", &[w])?;
            }
        }
        Ok(())
    }

    pub fn set_attr(self: &Rc<Self>, it: &mut Interp, i: Id, name: &Str, v: Option<Str>) -> R<()> {
        let (old, custom) = {
            let mut t = self.t.borrow_mut();
            let old = t.attr(i, name).cloned();
            if old.is_none() && v.is_none() {
                return Ok(());
            }
            t.set_attr(i, name, v.clone());
            (old, t.of(i).done && t.of(i).space == Space::Html && t.of(i).name.contains('-'))
        };
        if self.watched.get() > 0 {
            let w = self.wrap(i);
            self.hook(it, "attribute", &[w, name.clone().into(), Value::from(old.clone()).or_null()])?;
        }
        if custom {
            let w = self.wrap(i);
            self.hook(it, "changed", &[w, name.clone().into(), Value::from(old).or_null(), Value::from(v.clone()).or_null()])?;
        }
        if v.is_some() && matches!(&**name, "src" | "href" | "srcset") && matches!(&*self.t.borrow().of(i).name, "img" | "script" | "iframe" | "link") {
            let w = self.wrap(i);
            self.hook(it, "source", &[w])?;
        }
        Ok(())
    }

    fn set_text(self: &Rc<Self>, it: &mut Interp, i: Id, s: Str) -> R<()> {
        let what = self.t.borrow().of(i).what;
        match what {
            What::Text | What::Comment => {
                let old = {
                    let mut t = self.t.borrow_mut();
                    t.version += 1;
                    std::mem::replace(&mut t.at(i).text, s)
                };
                if self.watched.get() > 0 {
                    let w = self.wrap(i);
                    self.hook(it, "text", &[w, old.into()])?;
                }
                Ok(())
            }
            What::Element | What::Fragment => {
                let one = {
                    let t = self.t.borrow();
                    let n = t.of(i);
                    (n.first != NONE && n.first == n.last && t.of(n.first).what == What::Text && self.watched.get() == 0).then_some(n.first)
                };
                if let (Some(k), false) = (one, s.is_empty()) {
                    // A new node, as scripts may hold the old one.
                    if self.t.borrow().of(k).wrap.is_none() {
                        let mut t = self.t.borrow_mut();
                        t.version += 1;
                        t.at(k).text = s;
                        return Ok(());
                    }
                }
                let f = {
                    let mut t = self.t.borrow_mut();
                    let f = t.make(What::Fragment, Space::Other, word("#document-fragment"));
                    if !s.is_empty() {
                        let k = t.text(s);
                        t.link(f, k, NONE);
                    }
                    f
                };
                self.replace_all(it, i, f)
            }
            _ => Ok(()),
        }
    }

    /// Puts what a fragment has in the place of all children.
    fn replace_all(self: &Rc<Self>, it: &mut Interp, i: Id, f: Id) -> R<()> {
        let old: Vec<Id> = self.t.borrow().kids(i).collect();
        for k in &old {
            self.remove(it, *k, false)?;
        }
        let new: Vec<Id> = self.t.borrow().kids(f).collect();
        {
            let mut t = self.t.borrow_mut();
            for k in &new {
                t.unlink(*k);
                t.link(i, *k, NONE);
            }
        }
        if !old.is_empty() || !new.is_empty() {
            self.told(it, i, new.clone(), old, NONE, NONE)?;
        }
        self.came(it, &new)
    }

    /// Nodes and texts that a call was given, as one node.
    fn gather(self: &Rc<Self>, it: &mut Interp, a: &[Value]) -> R<Id> {
        if let [one] = a {
            if let Some(i) = id_of(one) {
                return Ok(i);
            }
        }
        let f = self.t.borrow_mut().make(What::Fragment, Space::Other, word("#document-fragment"));
        for v in a {
            let k = match id_of(v) {
                Some(k) => k,
                None => {
                    let s = it.to_text(v)?;
                    self.t.borrow_mut().text(s)
                }
            };
            self.insert(it, f, k, NONE)?;
        }
        Ok(f)
    }
}

trait OrNull {
    fn or_null(self) -> Value;
}

impl OrNull for Value {
    fn or_null(self) -> Value {
        if self.is_undef() { Value::Null } else { self }
    }
}

fn class_of(n: &str) -> &'static str {
    match n {
        "a" => "HTMLAnchorElement",
        "area" => "HTMLAreaElement",
        "audio" => "HTMLAudioElement",
        "base" => "HTMLBaseElement",
        "blockquote" | "q" => "HTMLQuoteElement",
        "body" => "HTMLBodyElement",
        "br" => "HTMLBRElement",
        "button" => "HTMLButtonElement",
        "canvas" => "HTMLCanvasElement",
        "caption" => "HTMLTableCaptionElement",
        "col" | "colgroup" => "HTMLTableColElement",
        "data" => "HTMLDataElement",
        "datalist" => "HTMLDataListElement",
        "del" | "ins" => "HTMLModElement",
        "details" => "HTMLDetailsElement",
        "dialog" => "HTMLDialogElement",
        "div" => "HTMLDivElement",
        "dl" => "HTMLDListElement",
        "embed" => "HTMLEmbedElement",
        "fieldset" => "HTMLFieldSetElement",
        "form" => "HTMLFormElement",
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "HTMLHeadingElement",
        "head" => "HTMLHeadElement",
        "hr" => "HTMLHRElement",
        "html" => "HTMLHtmlElement",
        "iframe" => "HTMLIFrameElement",
        "img" => "HTMLImageElement",
        "input" => "HTMLInputElement",
        "label" => "HTMLLabelElement",
        "legend" => "HTMLLegendElement",
        "li" => "HTMLLIElement",
        "link" => "HTMLLinkElement",
        "map" => "HTMLMapElement",
        "menu" => "HTMLMenuElement",
        "meta" => "HTMLMetaElement",
        "meter" => "HTMLMeterElement",
        "object" => "HTMLObjectElement",
        "ol" => "HTMLOListElement",
        "optgroup" => "HTMLOptGroupElement",
        "option" => "HTMLOptionElement",
        "output" => "HTMLOutputElement",
        "p" => "HTMLParagraphElement",
        "picture" => "HTMLPictureElement",
        "pre" | "listing" | "xmp" => "HTMLPreElement",
        "progress" => "HTMLProgressElement",
        "script" => "HTMLScriptElement",
        "select" => "HTMLSelectElement",
        "slot" => "HTMLSlotElement",
        "source" => "HTMLSourceElement",
        "span" => "HTMLSpanElement",
        "style" => "HTMLStyleElement",
        "table" => "HTMLTableElement",
        "tbody" | "thead" | "tfoot" => "HTMLTableSectionElement",
        "td" | "th" => "HTMLTableCellElement",
        "template" => "HTMLTemplateElement",
        "textarea" => "HTMLTextAreaElement",
        "time" => "HTMLTimeElement",
        "title" => "HTMLTitleElement",
        "tr" => "HTMLTableRowElement",
        "track" => "HTMLTrackElement",
        "ul" => "HTMLUListElement",
        "video" => "HTMLVideoElement",
        "abbr" | "address" | "article" | "aside" | "b" | "bdi" | "bdo" | "center" | "cite" | "code" | "dd" | "dfn" | "dt" | "em" | "figcaption" | "figure" | "footer" | "header" | "hgroup" | "i" | "kbd" | "main" | "mark" | "nav" | "noscript" | "rp" | "rt" | "ruby" | "s" | "samp" | "search" | "section" | "small" | "strike" | "strong" | "sub" | "summary" | "sup" | "tt" | "u" | "var" | "wbr" | "big" | "nobr" | "noembed" | "noframes" | "acronym" => "HTMLElement",
        n if n.contains('-') => "HTMLElement",
        _ => "HTMLUnknownElement",
    }
}

/// The most nodes that a page can have.
const MOST: usize = 1_000_000;

// ---------------------------------------------------------------------------
// Lists that follow the tree

enum Of {
    Nodes,
    Elements,
    Tag(Str),
    Class(Vec<String>),
}

struct Live {
    page: Rc<Page>,
    root: Id,
    of: Of,
    got: RefCell<(u64, Vec<Id>)>,
}

impl Live {
    fn with<T>(&self, f: impl FnOnce(&[Id]) -> T) -> T {
        let t = self.page.t.borrow();
        let mut g = self.got.borrow_mut();
        if g.0 != t.version {
            let below = |test: &dyn Fn(Id) -> bool| t.below(self.root).filter(|e| t.is_element(*e) && test(*e)).collect();
            g.1 = match &self.of {
                Of::Nodes => t.kids(self.root).collect(),
                Of::Elements => t.elements(self.root).collect(),
                Of::Tag(n) => below(&|e| &**n == "*" || t.of(e).name == *n || t.of(e).space == Space::Html && t.of(e).name.eq_ignore_ascii_case(n)),
                Of::Class(c) => below(&|e| t.attr(e, "class").is_some_and(|v| c.iter().all(|c| v.split_ascii_whitespace().any(|x| x == c)))),
            };
            g.0 = t.version;
        }
        f(&g.1)
    }
}

impl Host for Live {
    fn get(&self, _: &mut Interp, _: &Value, k: Key) -> R<Option<Value>> {
        if let Some(i) = k.as_index() {
            let n = self.with(|l| l.get(i).copied());
            return Ok(n.map(|n| self.page.wrap(n)));
        }
        if k == key::LENGTH {
            return Ok(Some(self.with(<[Id]>::len).into()));
        }
        if k.is_symbol() || matches!(self.of, Of::Nodes) {
            return Ok(None);
        }
        let name = k.text();
        if matches!(&*name, "item" | "namedItem" | "forEach" | "keys" | "values" | "entries" | "constructor" | "slice" | "map" | "filter" | "toString" | "nodeType" | "jquery") {
            return Ok(None);
        }
        let n = self.with(|l| {
            let t = self.page.t.borrow();
            l.iter().copied().find(|e| t.attr(*e, "id") == Some(&name) || t.attr(*e, "name") == Some(&name))
        });
        Ok(n.map(|n| self.page.wrap(n)))
    }

    fn keys(&self, _: &mut Interp) -> Vec<Key> {
        (0..self.with(<[Id]>::len)).map(|i| Key::index(i as u32)).collect()
    }
}

fn live(page: &Rc<Page>, root: Id, of: Of) -> Value {
    let class = if matches!(of, Of::Nodes) { "NodeList" } else { "HTMLCollection" };
    let proto = page.protos.borrow().get(class).cloned();
    make(Kind::Host(Rc::new(Live { page: page.clone(), root, of, got: RefCell::new((u64::MAX, Vec::new())) })), class, proto).into()
}

// ---------------------------------------------------------------------------

/// Names of attributes as they are kept: small in HTML.
fn attr_name(it: &mut Interp, page: &Rc<Page>, i: Id, v: &Value) -> R<Str> {
    let s = it.to_text(v)?;
    let html = page.t.borrow().of(i).space == Space::Html;
    Ok(if html && str::bytes(&s).any(|b| b.is_ascii_uppercase()) { s.to_ascii_lowercase().into() } else { s })
}

/// The name without what stands before `:`.
fn local(s: &str) -> &str {
    s.rsplit(':').next().unwrap_or(s)
}

fn nodes(b: &Bind) {
    b.g("nodeType", |_, p, i| {
        Ok(match p.t.borrow().of(i).what {
            What::Element => 1.0,
            What::Text => 3.0,
            What::Comment => 8.0,
            What::Document => 9.0,
            What::Doctype => 10.0,
            What::Fragment => 11.0,
        }
        .into())
    });
    b.g("nodeName", |_, p, i| {
        let t = p.t.borrow();
        let n = t.of(i);
        Ok(if n.what == What::Element && n.space == Space::Html { word(&n.name.to_ascii_uppercase()).into() } else { n.name.clone().into() })
    });
    b.g("parentNode", |_, p, i| {
        let k = p.t.borrow().of(i).parent;
        Ok(p.wrap(k))
    });
    b.g("parentElement", |_, p, i| {
        let k = p.t.borrow().of(i).parent;
        let is = p.t.borrow().is_element(k);
        Ok(if is { p.wrap(k) } else { Value::Null })
    });
    b.g("firstChild", |_, p, i| {
        let k = p.t.borrow().of(i).first;
        Ok(p.wrap(k))
    });
    b.g("lastChild", |_, p, i| {
        let k = p.t.borrow().of(i).last;
        Ok(p.wrap(k))
    });
    b.g("previousSibling", |_, p, i| {
        let k = p.t.borrow().of(i).prev;
        Ok(p.wrap(k))
    });
    b.g("nextSibling", |_, p, i| {
        let k = p.t.borrow().of(i).next;
        Ok(p.wrap(k))
    });
    b.g("childNodes", |_, p, i| Ok(live(p, i, Of::Nodes)));
    b.g("isConnected", |_, p, i| Ok(p.t.borrow().is_seen(i).into()));
    b.g("ownerDocument", |_, p, i| {
        let r = {
            let t = p.t.borrow();
            let r = t.root(i);
            if t.of(i).what == What::Document { NONE } else if t.of(r).what == What::Document { r } else { 0 }
        };
        Ok(p.wrap(r))
    });
    b.gs(
        "nodeValue",
        |_, p, i| {
            let t = p.t.borrow();
            Ok(if matches!(t.of(i).what, What::Text | What::Comment) { t.of(i).text.clone().into() } else { Value::Null })
        },
        Some(|it, p, i, v| {
            let s = text_or_empty(it, v)?;
            if matches!(p.t.borrow().of(i).what, What::Text | What::Comment) { p.set_text(it, i, s) } else { Ok(()) }
        }),
    );
    b.gs(
        "textContent",
        |_, p, i| {
            let t = p.t.borrow();
            Ok(if matches!(t.of(i).what, What::Document | What::Doctype) { Value::Null } else { t.text_of(i).into() })
        },
        Some(|it, p, i, v| {
            let s = text_or_empty(it, v)?;
            p.set_text(it, i, s)
        }),
    );
    b.m("hasChildNodes", 0, |_, p, i, _| Ok((p.t.borrow().of(i).first != NONE).into()));
    b.m("appendChild", 1, |it, p, i, a| {
        let k = node_arg(it, a, 0, "appendChild")?;
        p.insert(it, i, k, NONE)?;
        Ok(arg(a, 0))
    });
    b.m("insertBefore", 2, |it, p, i, a| {
        let k = node_arg(it, a, 0, "insertBefore")?;
        let before = if arg(a, 1).is_nullish() { NONE } else { node_arg(it, a, 1, "insertBefore")? };
        p.insert(it, i, k, before)?;
        Ok(arg(a, 0))
    });
    b.m("removeChild", 1, |it, p, i, a| {
        let k = node_arg(it, a, 0, "removeChild")?;
        if p.t.borrow().of(k).parent != i {
            return Err(p.fail(it, "NotFoundError", "Failed to execute 'removeChild' on 'Node': The node to be removed is not a child of this node."));
        }
        p.remove(it, k, true)?;
        Ok(arg(a, 0))
    });
    b.m("replaceChild", 2, |it, p, i, a| {
        let (new, old) = (node_arg(it, a, 0, "replaceChild")?, node_arg(it, a, 1, "replaceChild")?);
        if p.t.borrow().of(old).parent != i {
            return Err(p.fail(it, "NotFoundError", "Failed to execute 'replaceChild' on 'Node': The node to be replaced is not a child of this node."));
        }
        if new != old {
            let mut next = p.t.borrow().of(old).next;
            if next == new {
                next = p.t.borrow().of(new).next;
            }
            p.remove(it, old, true)?;
            p.insert(it, i, new, next)?;
        }
        Ok(arg(a, 1))
    });
    b.m("cloneNode", 0, |it, p, i, a| {
        let c = p.t.borrow_mut().copy(i, arg(a, 0).truthy());
        p.upgrade(it, c)?;
        Ok(p.wrap(c))
    });
    b.m("contains", 1, |_, p, i, a| {
        let k = a.first().and_then(id_of);
        Ok(k.is_some_and(|k| p.t.borrow().holds(i, k)).into())
    });
    b.m("getRootNode", 0, |it, p, i, a| {
        let mut r = p.t.borrow().root(i);
        if let Some(o) = a.first().filter(|o| o.as_obj().is_some()) {
            if it.get(o, "composed".into())?.truthy() {
                while p.t.borrow().of(r).host != NONE {
                    let h = p.t.borrow().of(r).host;
                    r = p.t.borrow().root(h);
                }
            }
        }
        Ok(p.wrap(r))
    });
    b.m("compareDocumentPosition", 1, |it, p, i, a| {
        let k = node_arg(it, a, 0, "compareDocumentPosition")?;
        let t = p.t.borrow();
        let n = if i == k {
            0
        } else if t.root(i) != t.root(k) {
            37
        } else if t.holds(i, k) {
            20
        } else if t.holds(k, i) {
            10
        } else {
            let path = |mut n: Id| {
                let mut v = vec![n];
                while t.of(n).parent != NONE {
                    n = t.of(n).parent;
                    v.push(n);
                }
                v.reverse();
                v
            };
            let (x, y) = (path(i), path(k));
            let d = x.iter().zip(&y).position(|(a, b)| a != b).unwrap_or(0);
            let mut n = t.of(x[d]).next;
            while n != NONE && n != y[d] {
                n = t.of(n).next;
            }
            if n == NONE { 2 } else { 4 }
        };
        Ok((n as f64).into())
    });
    b.m("isSameNode", 1, |_, _, i, a| Ok((a.first().and_then(id_of) == Some(i)).into()));
    b.m("isEqualNode", 1, |_, p, i, a| {
        let Some(k) = a.first().and_then(id_of) else { return Ok(false.into()) };
        let t = p.t.borrow();
        let (mut x, mut y) = (String::new(), String::new());
        t.write(i, &mut x);
        t.write(k, &mut y);
        Ok((x == y && t.of(i).what == t.of(k).what).into())
    });
    b.m("normalize", 0, |it, p, i, _| {
        let mut at = { let t = p.t.borrow(); t.after(i, i) };
        while at != NONE {
            let next = { let t = p.t.borrow(); t.after(at, i) };
            let (text, empty) = { let t = p.t.borrow(); (t.of(at).what == What::Text, t.of(at).text.is_empty()) };
            if text && empty {
                p.remove(it, at, true)?;
            } else if text && next != NONE && p.t.borrow().of(at).next == next && p.t.borrow().of(next).what == What::Text {
                let s = { let t = p.t.borrow(); t.of(at).text.join(&t.of(next).text) };
                p.set_text(it, at, s)?;
                p.remove(it, next, true)?;
                continue;
            }
            at = next;
        }
        Ok(Value::Undef)
    });
}

/// Of what has elements in it: elements, documents, fragments.
fn parents(b: &Bind) {
    b.g("children", |_, p, i| Ok(live(p, i, Of::Elements)));
    b.g("childElementCount", |_, p, i| Ok(p.t.borrow().elements(i).count().into()));
    b.g("firstElementChild", |_, p, i| {
        let k = p.t.borrow().elements(i).next().unwrap_or(NONE);
        Ok(p.wrap(k))
    });
    b.g("lastElementChild", |_, p, i| {
        let k = p.t.borrow().elements(i).last().unwrap_or(NONE);
        Ok(p.wrap(k))
    });
    b.m("append", 0, |it, p, i, a| {
        let k = p.gather(it, a)?;
        p.insert(it, i, k, NONE)?;
        Ok(Value::Undef)
    });
    b.m("prepend", 0, |it, p, i, a| {
        let k = p.gather(it, a)?;
        let first = p.t.borrow().of(i).first;
        p.insert(it, i, k, first)?;
        Ok(Value::Undef)
    });
    b.m("replaceChildren", 0, |it, p, i, a| {
        let k = p.gather(it, a)?;
        let old: Vec<Id> = p.t.borrow().kids(i).filter(|o| *o != k).collect();
        for o in old {
            p.remove(it, o, true)?;
        }
        p.insert(it, i, k, NONE)?;
        Ok(Value::Undef)
    });
    b.m("querySelector", 1, |it, p, i, a| {
        let s = it.to_text(&arg(a, 0))?;
        let l = p.selectors(it, &s)?;
        let k = p.t.borrow().find(i, &l, true).first().copied().unwrap_or(NONE);
        Ok(p.wrap(k))
    });
    b.m("querySelectorAll", 1, |it, p, i, a| {
        let s = it.to_text(&arg(a, 0))?;
        let l = p.selectors(it, &s)?;
        let k = p.t.borrow().find(i, &l, false);
        Ok(p.list(it, k, "NodeList"))
    });
    b.m("getElementsByTagName", 1, |it, p, i, a| Ok(live(p, i, Of::Tag(it.to_text(&arg(a, 0))?))));
    b.m("getElementsByTagNameNS", 2, |it, p, i, a| Ok(live(p, i, Of::Tag(it.to_text(&arg(a, 1))?))));
    b.m("getElementsByClassName", 1, |it, p, i, a| {
        let c = it.to_text(&arg(a, 0))?;
        Ok(live(p, i, Of::Class(c.split_ascii_whitespace().map(String::from).collect())))
    });
    b.m("getElementById", 1, |it, p, i, a| {
        let s = it.to_text(&arg(a, 0))?;
        let k = p.by_id(i, &s);
        Ok(p.wrap(k))
    });
}

/// Of what has a parent: elements, texts, comments.
fn children(b: &Bind) {
    b.m("remove", 0, |it, p, i, _| p.remove(it, i, true).map(|_| Value::Undef));
    b.m("before", 0, |it, p, i, a| {
        let up = p.t.borrow().of(i).parent;
        if up != NONE {
            let k = p.gather(it, a)?;
            p.insert(it, up, k, i)?;
        }
        Ok(Value::Undef)
    });
    b.m("after", 0, |it, p, i, a| {
        let up = p.t.borrow().of(i).parent;
        if up != NONE {
            let k = p.gather(it, a)?;
            let next = p.t.borrow().of(i).next;
            p.insert(it, up, k, if next == k { p.t.borrow().of(k).next } else { next })?;
        }
        Ok(Value::Undef)
    });
    b.m("replaceWith", 0, |it, p, i, a| {
        let up = p.t.borrow().of(i).parent;
        if up != NONE {
            let k = p.gather(it, a)?;
            if k != i {
                p.insert(it, up, k, i)?;
                p.remove(it, i, true)?;
            }
        }
        Ok(Value::Undef)
    });
    b.g("nextElementSibling", |_, p, i| {
        let k = p.t.borrow().following(i);
        Ok(p.wrap(k))
    });
    b.g("previousElementSibling", |_, p, i| {
        let k = p.t.borrow().before(i);
        Ok(p.wrap(k))
    });
}

fn elements(b: &Bind) {
    b.g("tagName", |_, p, i| {
        let t = p.t.borrow();
        let n = t.of(i);
        Ok(if n.space == Space::Html { word(&n.name.to_ascii_uppercase()).into() } else { n.name.clone().into() })
    });
    b.g("localName", |_, p, i| Ok(local(&p.t.borrow().of(i).name).into()));
    b.g("prefix", |_, p, i| Ok(p.t.borrow().of(i).name.split_once(':').map_or(Value::Null, |x| x.0.into())));
    b.g("namespaceURI", |_, p, i| {
        Ok(match p.t.borrow().of(i).space {
            Space::Html => "http://www.w3.org/1999/xhtml".into(),
            Space::Svg => "http://www.w3.org/2000/svg".into(),
            Space::Math => "http://www.w3.org/1998/Math/MathML".into(),
            Space::Other => Value::Null,
        })
    });
    b.m("getAttribute", 1, |it, p, i, a| {
        let n = attr_name(it, p, i, &arg(a, 0))?;
        Ok(p.t.borrow().attr(i, &n).map_or(Value::Null, |v| v.clone().into()))
    });
    b.m("getAttributeNS", 2, |it, p, i, a| {
        let n = it.to_text(&arg(a, 1))?;
        let t = p.t.borrow();
        Ok(t.of(i).attrs.iter().find(|x| x.0 == n || local(&x.0) == &*n).map_or(Value::Null, |v| v.1.clone().into()))
    });
    b.m("hasAttribute", 1, |it, p, i, a| {
        let n = attr_name(it, p, i, &arg(a, 0))?;
        Ok(p.t.borrow().attr(i, &n).is_some().into())
    });
    b.m("hasAttributeNS", 2, |it, p, i, a| {
        let n = it.to_text(&arg(a, 1))?;
        Ok(p.t.borrow().of(i).attrs.iter().any(|x| local(&x.0) == &*n).into())
    });
    b.m("setAttribute", 2, |it, p, i, a| {
        let n = attr_name(it, p, i, &arg(a, 0))?;
        if n.is_empty() || n.contains([' ', '\n', '\t', '/', '>', '=']) {
            return Err(p.fail(it, "InvalidCharacterError", &format!("Failed to execute 'setAttribute' on 'Element': '{n}' is not a valid attribute name.")));
        }
        let v = it.to_text(&arg(a, 1))?;
        p.set_attr(it, i, &n, Some(v)).map(|_| Value::Undef)
    });
    b.m("setAttributeNS", 3, |it, p, i, a| {
        let (n, v) = (it.to_text(&arg(a, 1))?, it.to_text(&arg(a, 2))?);
        p.set_attr(it, i, &n, Some(v)).map(|_| Value::Undef)
    });
    b.m("removeAttribute", 1, |it, p, i, a| {
        let n = attr_name(it, p, i, &arg(a, 0))?;
        p.set_attr(it, i, &n, None).map(|_| Value::Undef)
    });
    b.m("removeAttributeNS", 2, |it, p, i, a| {
        let n = it.to_text(&arg(a, 1))?;
        let n = p.t.borrow().of(i).attrs.iter().find(|x| x.0 == n || local(&x.0) == &*n).map(|x| x.0.clone());
        n.map_or(Ok(()), |n| p.set_attr(it, i, &n, None)).map(|_| Value::Undef)
    });
    b.m("getAttributeNames", 0, |it, p, i, _| {
        let l = p.t.borrow().of(i).attrs.iter().map(|a| a.0.clone().into()).collect();
        Ok(it.array(l))
    });
    b.m("hasAttributes", 0, |_, p, i, _| Ok((!p.t.borrow().of(i).attrs.is_empty()).into()));
    for n in ["matches", "webkitMatchesSelector", "msMatchesSelector"] {
        b.m(n, 1, |it, p, i, a| {
            let s = it.to_text(&arg(a, 0))?;
            let l = p.selectors(it, &s)?;
            Ok(p.t.borrow().matches(&l, i, i).into())
        });
    }
    b.m("closest", 1, |it, p, i, a| {
        let s = it.to_text(&arg(a, 0))?;
        let l = p.selectors(it, &s)?;
        let mut k = i;
        {
            let t = p.t.borrow();
            while k != NONE && !(t.is_element(k) && t.matches(&l, k, i)) {
                k = t.of(k).parent;
            }
        }
        Ok(p.wrap(k))
    });
    b.gs(
        "innerHTML",
        |_, p, i| {
            let t = p.t.borrow();
            let mut s = String::new();
            t.write_inner(if t.is(i, "template") { t.of(i).inner } else { i }, &mut s);
            Ok(s.into())
        },
        Some(inner),
    );
    b.gs(
        "outerHTML",
        |_, p, i| {
            let mut s = String::new();
            p.t.borrow().write(i, &mut s);
            Ok(s.into())
        },
        Some(|it, p, i, v| {
            let s = text_or_empty(it, v)?;
            let up = p.t.borrow().of(i).parent;
            if up == NONE {
                return Ok(());
            }
            let (name, space) = { let t = p.t.borrow(); (t.of(up).name.clone(), t.of(up).space) };
            let f = p.t.borrow_mut().parse(&s, &name, if space == Space::Other { Space::Html } else { space });
            p.insert(it, up, f, i)?;
            p.remove(it, i, true)
        }),
    );
    b.m("insertAdjacentHTML", 2, |it, p, i, a| {
        let (at, s) = (it.to_text(&arg(a, 0))?.to_ascii_lowercase(), it.to_text(&arg(a, 1))?);
        let up = p.t.borrow().of(i).parent;
        let around = matches!(&at[..], "beforebegin" | "afterend");
        let to = if around { up } else { i };
        if to == NONE {
            return Ok(Value::Undef);
        }
        let (name, space) = { let t = p.t.borrow(); (t.of(to).name.clone(), t.of(to).space) };
        let f = p.t.borrow_mut().parse(&s, &name, if space == Space::Other { Space::Html } else { space });
        let before = match &at[..] {
            "beforebegin" => i,
            "afterbegin" => p.t.borrow().of(i).first,
            "beforeend" => NONE,
            _ => p.t.borrow().of(i).next,
        };
        p.insert(it, to, f, before)?;
        Ok(Value::Undef)
    });
}

/// Puts what a text says in the place of what is in a node.
fn inner(it: &mut Interp, p: &Rc<Page>, i: Id, v: &Value) -> R<()> {
    let s = text_or_empty(it, v)?;
    let (name, space, to) = {
        let t = p.t.borrow();
        let n = if t.of(i).host != NONE { t.of(t.of(i).host) } else { t.of(i) };
        (n.name.clone(), n.space, if t.is(i, "template") { t.of(i).inner } else { i })
    };
    let f = p.t.borrow_mut().parse(&s, &name, if space == Space::Other { Space::Html } else { space });
    p.replace_all(it, to, f)
}

/// Gives the kinds of nodes what they can do; `kinds` has them by name.
pub fn install(it: &mut Interp, page: &Rc<Page>, kinds: &Value) -> R<()> {
    let proto = |it: &mut Interp, n: &str| -> R<ObjRc> {
        let c = it.get(kinds, Key::from(n))?;
        let p = it.get(&c, key::PROTOTYPE)?;
        p.as_obj().cloned().ok_or_else(|| it.type_error(n))
    };
    let (node, element, document, fragment, chars, doctype, shadow) =
        (proto(it, "Node")?, proto(it, "Element")?, proto(it, "Document")?, proto(it, "DocumentFragment")?, proto(it, "CharacterData")?, proto(it, "DocumentType")?, proto(it, "ShadowRoot")?);
    let bind = |to| Bind { it, page, to };
    nodes(&bind(&node));
    for p in [&element, &document, &fragment] {
        parents(&bind(p));
    }
    for p in [&element, &chars, &doctype] {
        children(&bind(p));
    }
    elements(&bind(&element));
    bind(&shadow).gs(
        "innerHTML",
        |_, p, i| {
            let mut s = String::new();
            p.t.borrow().write_inner(i, &mut s);
            Ok(s.into())
        },
        Some(inner),
    );
    bind(&chars).gs(
        "data",
        |_, p, i| Ok(p.t.borrow().of(i).text.clone().into()),
        Some(|it, p, i, v| {
            let s = text_or_empty(it, v)?;
            p.set_text(it, i, s)
        }),
    );
    bind(&chars).g("length", |_, p, i| Ok(p.t.borrow().of(i).text.len16().into()));
    Ok(())
}
