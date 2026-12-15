//! What PostScript programs work with: numbers, names, strings, arrays,
//! dictionaries and files, all shared the way the language shares them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

pub type Name = u32;

/// Names as numbers.
#[derive(Default)]
pub struct Names {
    by: HashMap<Rc<[u8]>, Name>,
    list: Vec<Rc<[u8]>>,
}

impl Names {
    pub fn get(&mut self, n: &[u8]) -> Name {
        if let Some(i) = self.by.get(n) {
            return *i;
        }
        let k: Rc<[u8]> = n.into();
        self.list.push(k.clone());
        self.by.insert(k, self.list.len() as Name - 1);
        self.list.len() as Name - 1
    }
    pub fn text(&self, n: Name) -> Rc<[u8]> {
        self.list[n as usize].clone()
    }
}

/// Part of an array or a string that others may share.
pub struct View<T>
where
    Vec<T>: Bury,
{
    pub data: Rc<Held<Vec<T>>>,
    pub at: usize,
    pub len: usize,
}

impl<T> Clone for View<T>
where
    Vec<T>: Bury,
{
    fn clone(&self) -> View<T> {
        View { data: self.data.clone(), at: self.at, len: self.len }
    }
}

impl<T: Clone> View<T>
where
    Vec<T>: Bury,
{
    pub fn new(v: Vec<T>, level: u32) -> View<T> {
        View { at: 0, len: v.len(), data: Rc::new(Held { v: RefCell::new(v), level: Cell::new(level) }) }
    }
    pub fn part(&self, at: usize, len: usize) -> View<T> {
        View { data: self.data.clone(), at: self.at + at, len }
    }
    pub fn get(&self, i: usize) -> Option<T> {
        if i < self.len { self.data.v.borrow().get(self.at + i).cloned() } else { None }
    }
    pub fn to_vec(&self) -> Vec<T> {
        self.data.v.borrow()[self.at..self.at + self.len].to_vec()
    }
    /// The same place of the same data.
    pub fn same(&self, o: &View<T>) -> bool {
        Rc::ptr_eq(&self.data, &o.data) && self.at == o.at && self.len == o.len
    }
}

/// Something that `restore` may have to bring back: at which level of
/// `save` it was last kept.
pub struct Held<T: Bury> {
    pub v: RefCell<T>,
    pub level: Cell<u32>,
}

/// What may hold others of its kind gives them up one after the other: a
/// million of them in each other must not need a million calls.
pub trait Bury {
    fn bury(&mut self) -> Vec<Obj> {
        Vec::new()
    }
}

impl Bury for Vec<u8> {}

impl Bury for Vec<Obj> {
    fn bury(&mut self) -> Vec<Obj> {
        if self.iter().any(|o| matches!(o.v, Val::Arr(_) | Val::Dict(_))) { std::mem::take(self) } else { Vec::new() }
    }
}

impl Bury for Map {
    fn bury(&mut self) -> Vec<Obj> {
        if self.iter().any(|o| matches!(o.1.v, Val::Arr(_) | Val::Dict(_))) { std::mem::take(&mut self.list).into_iter().flatten().map(|e| e.1).collect() } else { Vec::new() }
    }
}

thread_local! {
    static GRAVES: RefCell<(bool, Vec<Obj>)> = const { RefCell::new((false, Vec::new())) };
}

impl<T: Bury> Drop for Held<T> {
    fn drop(&mut self) {
        let v = self.v.get_mut().bury();
        if v.is_empty() {
            return;
        }
        // Whoever comes first clears all that the others leave.
        let first = GRAVES.try_with(|g| {
            let mut g = g.borrow_mut();
            g.1.extend(v);
            !std::mem::replace(&mut g.0, true)
        });
        if first != Ok(true) {
            return;
        }
        while let Some(o) = GRAVES.with(|g| g.borrow_mut().1.pop()) {
            drop(o);
        }
        GRAVES.with(|g| g.borrow_mut().0 = false);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Key {
    Name(Name),
    Int(i64),
    Real(u64),
    Bool(bool),
    Other(usize),
}

/// A dictionary that remembers the order in which things came.
#[derive(Clone, Default)]
pub struct Map {
    at: HashMap<Key, usize, Fast>,
    list: Vec<Option<(Key, Obj)>>,
}

#[derive(Clone, Default)]
pub struct Fast(u64);

impl std::hash::BuildHasher for Fast {
    type Hasher = Fast;
    fn build_hasher(&self) -> Fast {
        Fast(0)
    }
}

impl std::hash::Hasher for Fast {
    fn finish(&self) -> u64 {
        self.0 ^ self.0 >> 29
    }
    fn write(&mut self, b: &[u8]) {
        for c in b {
            self.write_u64(*c as u64);
        }
    }
    fn write_u8(&mut self, v: u8) {
        self.write_u64(v as u64);
    }
    fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64);
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517C_C1B7_2722_0A95);
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
    fn write_isize(&mut self, v: isize) {
        self.write_u64(v as u64);
    }
}

impl Map {
    pub fn get(&self, k: Key) -> Option<&Obj> {
        self.list[*self.at.get(&k)?].as_ref().map(|e| &e.1)
    }
    pub fn put(&mut self, k: Key, v: Obj) {
        if let Some(i) = self.at.get(&k) {
            self.list[*i] = Some((k, v));
            return;
        }
        self.at.insert(k, self.list.len());
        self.list.push(Some((k, v)));
    }
    pub fn remove(&mut self, k: Key) {
        if let Some(i) = self.at.remove(&k) {
            self.list[i] = None;
        }
    }
    pub fn len(&self) -> usize {
        self.at.len()
    }
    pub fn iter(&self) -> impl Iterator<Item = &(Key, Obj)> {
        self.list.iter().flatten()
    }
}

pub type Dict = Rc<Held<Map>>;
pub type Str = View<u8>;
pub type Arr = View<Obj>;
pub type FileRef = Rc<super::file::File>;

#[derive(Clone)]
pub enum Val {
    Null,
    Mark,
    Bool(bool),
    Int(i64),
    Real(f64),
    Name(Name),
    Str(Str),
    Arr(Arr),
    Dict(Dict),
    Op(u16),
    File(FileRef),
    Save(u32),
    State(Rc<RefCell<super::graphics::State>>),
}

/// A value, and whether it is to be executed.
#[derive(Clone)]
pub struct Obj {
    pub v: Val,
    pub x: bool,
}

impl Obj {
    pub fn lit(v: Val) -> Obj {
        Obj { v, x: false }
    }
    pub fn int(v: i64) -> Obj {
        Obj::lit(Val::Int(v))
    }
    pub fn real(v: f64) -> Obj {
        Obj::lit(Val::Real(v))
    }
    pub fn bool(v: bool) -> Obj {
        Obj::lit(Val::Bool(v))
    }
    pub fn name(v: Name) -> Obj {
        Obj::lit(Val::Name(v))
    }
    pub fn null() -> Obj {
        Obj::lit(Val::Null)
    }
    pub fn num(&self) -> Option<f64> {
        match self.v {
            Val::Int(v) => Some(v as f64),
            Val::Real(v) => Some(v),
            _ => None,
        }
    }
    /// A number that ends as a whole one.
    pub fn whole(&self) -> Option<i64> {
        match self.v {
            Val::Int(v) => Some(v),
            Val::Real(v) if v.abs() < 9e15 => Some(v as i64),
            _ => None,
        }
    }
    pub fn dict(&self) -> Option<&Dict> {
        if let Val::Dict(d) = &self.v { Some(d) } else { None }
    }
    pub fn arr(&self) -> Option<&Arr> {
        if let Val::Arr(a) = &self.v { Some(a) } else { None }
    }
    pub fn str(&self) -> Option<&Str> {
        if let Val::Str(a) = &self.v { Some(a) } else { None }
    }
    pub fn is_proc(&self) -> bool {
        self.x && matches!(self.v, Val::Arr(_) | Val::Op(_))
    }
    pub fn nums(&self) -> Option<Vec<f64>> {
        self.arr()?.data.v.borrow().get(self.arr()?.at..self.arr()?.at + self.arr()?.len)?.iter().map(|o| o.num()).collect()
    }
    /// Where shared data lies, as what it is told apart by.
    pub fn place(&self) -> usize {
        match &self.v {
            Val::Str(s) => Rc::as_ptr(&s.data) as *const u8 as usize + s.at,
            Val::Arr(s) => Rc::as_ptr(&s.data) as *const u8 as usize + s.at * 8,
            Val::Dict(s) => Rc::as_ptr(s) as *const u8 as usize,
            Val::File(s) => Rc::as_ptr(s) as *const u8 as usize,
            Val::State(s) => Rc::as_ptr(s) as *const u8 as usize,
            _ => 0,
        }
    }
    pub fn same(&self, o: &Obj) -> bool {
        match (&self.v, &o.v) {
            (Val::Null, Val::Null) | (Val::Mark, Val::Mark) => true,
            (Val::Bool(a), Val::Bool(b)) => a == b,
            (Val::Name(a), Val::Name(b)) => a == b,
            (Val::Op(a), Val::Op(b)) => a == b,
            (Val::Save(a), Val::Save(b)) => a == b,
            (Val::Str(a), Val::Str(b)) => a.same(b) || a.len == b.len && a.to_vec() == b.to_vec(),
            (Val::Arr(a), Val::Arr(b)) => a.same(b),
            (Val::Dict(_), Val::Dict(_)) | (Val::File(_), Val::File(_)) | (Val::State(_), Val::State(_)) => self.place() == o.place(),
            _ => self.num().zip(o.num()).is_some_and(|(a, b)| a == b),
        }
    }
}
