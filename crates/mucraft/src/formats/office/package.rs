//! Office Open XML packages: parts of a zip archive and the relationships
//! between them (ECMA-376 part 2).

use super::dom::Dom;
use crate::formats::Info;
use crate::formats::zip::{resolve_path, Zip};
use std::collections::HashMap;
use std::sync::Arc;

pub struct Package {
    zip: Option<Zip>,
    /// Entry of every part by its lower-case name.
    index: HashMap<String, usize>,
    /// Parts at hand, for documents made from other formats.
    own: HashMap<String, Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct Rel {
    /// The last word of the relationship's type (`image`, `styles`, …).
    pub kind: String,
    /// Part name, or the address when `external`.
    pub target: Arc<str>,
    pub external: bool,
}

/// The relationships of one part by id.
#[derive(Default, Clone, Debug)]
pub struct Rels(HashMap<String, Rel>);

impl Rels {
    /// The part an id refers to.
    pub fn part(&self, id: Option<&str>) -> Option<&Arc<str>> {
        self.0.get(id?).filter(|r| !r.external).map(|r| &r.target)
    }

    /// The address an id refers to, when it is outside the package.
    pub fn address(&self, id: Option<&str>) -> Option<&Arc<str>> {
        self.0.get(id?).filter(|r| r.external).map(|r| &r.target)
    }

    /// The first part of a kind.
    pub fn of_kind(&self, kind: &str) -> Option<&Arc<str>> {
        self.0.values().find(|r| !r.external && r.kind == kind).map(|r| &r.target)
    }

}

impl Package {
    pub fn new(zip: Zip) -> Package {
        let index = zip.entries.iter().enumerate().rev().map(|(i, e)| (e.name.trim_start_matches('/').to_lowercase(), i)).collect();
        Package { zip: Some(zip), index, own: HashMap::new() }
    }

    pub fn empty() -> Package {
        Package { zip: None, index: HashMap::new(), own: HashMap::new() }
    }

    /// Adds or replaces a part.
    pub fn put(&mut self, name: &str, data: Vec<u8>) {
        self.own.insert(name.trim_start_matches('/').to_lowercase(), data);
    }

    pub fn part(&self, name: &str) -> Option<Vec<u8>> {
        let name = name.trim_start_matches('/').to_lowercase();
        if let Some(d) = self.own.get(&name) {
            return Some(d.clone());
        }
        let z = self.zip.as_ref()?;
        z.read(&z.entries[*self.index.get(&name)?])
    }

    pub fn xml(&self, name: &str) -> Option<Dom> {
        self.part(name).map(Dom::parse)
    }

    /// The relationships of a part (of the package itself for "").
    pub fn rels(&self, part: &str) -> Rels {
        let (dir, file) = part.rsplit_once('/').unwrap_or(("", part));
        let name = if dir.is_empty() { format!("_rels/{file}.rels") } else { format!("{dir}/_rels/{file}.rels") };
        let Some(d) = self.xml(&name) else { return Rels::default() };
        let mut m = HashMap::new();
        for r in d.root().elements().filter(|e| e.name() == "Relationship") {
            let (Some(id), Some(target)) = (r.attr_text("Id"), r.attr_text("Target")) else { continue };
            let external = r.attr("TargetMode") == Some("External");
            let target = if external { target.into_owned() } else { resolve_path(part, &target) };
            let kind = r.attr("Type").unwrap_or("").rsplit('/').next().unwrap_or("").to_string();
            m.insert(id.into_owned(), Rel { kind, target: target.into(), external });
        }
        Rels(m)
    }

    /// Title and author, from the core properties.
    pub fn info(&self) -> Info {
        let dom = self.rels("").of_kind("core-properties").and_then(|p| self.xml(p));
        let get = |n: &str| dom.as_ref().and_then(|d| d.root().child(n)).map(|e| e.text()).unwrap_or_default();
        Info { title: get("title"), author: get("creator"), subject: get("subject"), keywords: get("keywords") }
    }

    /// The part with the document itself, and its root element's name.
    pub fn main_part(&self) -> Option<Arc<str>> {
        let r = self.rels("");
        // Visio has a kind of its own.
        if let Some(p) = r.of_kind("officeDocument").or_else(|| r.of_kind("document")) {
            return Some(p.clone());
        }
        ["word/document.xml", "xl/workbook.xml", "ppt/presentation.xml", "visio/document.xml"].into_iter().find(|n| self.index.contains_key(*n) || self.own.contains_key(*n)).map(Arc::from)
    }
}
