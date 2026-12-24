//! OpenType Layout: the substitutions of `GSUB` and the positions of
//! `GPOS` (with `GDEF`, and `kern` for fonts without them), applied to a
//! run of glyphs. What features a script needs, and in which order, is for
//! [`super::shape`] to say.

use super::sfnt::SfntFont;
use super::vary;

/// A glyph of a run while it is worked on, and as it ends up. Distances
/// are in font units.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Glyph {
    pub gid: u32,
    /// The first character that it stands for.
    pub cluster: u32,
    pub adv: f32,
    pub dx: f32,
    pub dy: f32,
    /// That character (or the one that script rules put there).
    pub c: u32,
    /// The features that apply to it.
    pub mask: u32,
    /// Glyphs of different syllables do not see each other, where a feature
    /// asks for that.
    pub syllable: u32,
    /// What script rules keep here.
    pub kind: u8,
    pub place: u8,
    pub class: u8,
    pub(super) attach: u8,
    /// The ligature it is, or whose component (from 1) it belongs to.
    pub(super) lig: u16,
    pub(super) comp: u8,
    pub(super) parts: u8,
    pub ligated: bool,
    pub substituted: bool,
    pub multiplied: bool,
    /// It hangs on the glyph this far away (in a chain of cursive letters,
    /// or as a mark).
    pub(super) chain: i32,
    pub(super) mark: bool,
}

impl Glyph {
    pub fn new(gid: u32, c: u32, cluster: u32) -> Glyph {
        Glyph { gid, c, cluster, ..Glyph::default() }
    }
}

pub const BASE: u8 = 1;
pub const LIGATURE: u8 = 2;
pub const MARK: u8 = 3;

fn u16_at(d: &[u8], p: usize) -> usize {
    d.get(p..p + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as usize)
}

fn i16_at(d: &[u8], p: usize) -> f32 {
    u16_at(d, p) as u16 as i16 as f32
}

fn u32_at(d: &[u8], p: usize) -> usize {
    u16_at(d, p) << 16 | u16_at(d, p + 2)
}

fn from(d: &[u8], p: usize) -> &[u8] {
    d.get(p..).unwrap_or(&[])
}

/// The index of a glyph in a coverage table.
fn coverage(d: &[u8], gid: u32) -> Option<usize> {
    let (g, n) = (gid as usize, u16_at(d, 2));
    let (mut lo, mut hi) = (0, n);
    match u16_at(d, 0) {
        1 => {
            while lo < hi {
                let m = (lo + hi) / 2;
                match u16_at(d, 4 + 2 * m) {
                    v if v == g => return Some(m),
                    v if v < g => lo = m + 1,
                    _ => hi = m,
                }
            }
            None
        }
        2 => {
            while lo < hi {
                let m = (lo + hi) / 2;
                let r = from(d, 4 + 6 * m);
                if g < u16_at(r, 0) {
                    hi = m;
                } else if g > u16_at(r, 2) {
                    lo = m + 1;
                } else {
                    return Some(u16_at(r, 4) + g - u16_at(r, 0));
                }
            }
            None
        }
        _ => None,
    }
}

/// The class of a glyph; 0 when the table does not have it.
fn class(d: &[u8], gid: u32) -> usize {
    let g = gid as usize;
    match u16_at(d, 0) {
        1 => {
            let first = u16_at(d, 2);
            if g >= first && g - first < u16_at(d, 4) { u16_at(d, 6 + 2 * (g - first)) } else { 0 }
        }
        2 => {
            let (mut lo, mut hi) = (0, u16_at(d, 2));
            while lo < hi {
                let m = (lo + hi) / 2;
                let r = from(d, 4 + 6 * m);
                if g < u16_at(r, 0) {
                    hi = m;
                } else if g > u16_at(r, 2) {
                    lo = m + 1;
                } else {
                    return u16_at(r, 4);
                }
            }
            0
        }
        _ => 0,
    }
}

/// Glyphs that a lookup may begin with, roughly: bits of their numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Digest(u64, u64);

impl Digest {
    fn add(&mut self, a: usize, b: usize) {
        for (bits, shift) in [(&mut self.0, 0), (&mut self.1, 5)] {
            let (a, b) = (a >> shift, b >> shift);
            if b.saturating_sub(a) >= 63 {
                *bits = u64::MAX;
            } else {
                (a..=b).for_each(|g| *bits |= 1 << (g & 63));
            }
        }
    }

    /// Of a long table more may be meant than looking would tell.
    fn add_coverage(&mut self, d: &[u8]) {
        let n = u16_at(d, 2);
        if n > 8192 {
            *self = Digest(u64::MAX, u64::MAX);
        }
        for i in 0..n {
            if self.0 & self.1 == u64::MAX {
                break;
            }
            match u16_at(d, 0) {
                1 => self.add(u16_at(d, 4 + 2 * i), u16_at(d, 4 + 2 * i)),
                _ => self.add(u16_at(d, 4 + 6 * i), u16_at(d, 6 + 6 * i)),
            }
        }
    }

    pub fn of(g: u32) -> Digest {
        let mut d = Digest::default();
        d.add(g as usize, g as usize);
        d
    }

    pub fn join(self, o: Digest) -> Digest {
        Digest(self.0 | o.0, self.1 | o.1)
    }

    pub fn may_have(self, o: Digest) -> bool {
        self.0 & o.0 != 0 && self.1 & o.1 != 0
    }
}

/// A lookup with the glyphs (by their masks) that it is for.
#[derive(Clone, Copy, Debug)]
pub struct Use {
    pub lookup: u16,
    pub mask: u32,
    /// For alternates: which one.
    pub value: u16,
    pub digest: Digest,
    pub syllables: bool,
    /// The script's rules see to joiners, so that they do count between
    /// the glyphs of a ligature.
    pub joiners: bool,
}

/// The glyph layout tables of a font.
#[derive(Clone, Copy)]
pub struct Tables<'a> {
    pub gsub: &'a [u8],
    pub gpos: &'a [u8],
    gdef: &'a [u8],
    pub kern: &'a [u8],
    /// How values differ, for a font that was variable.
    changes: &'a [u8],
    font: &'a SfntFont,
}

impl<'a> Tables<'a> {
    pub fn new(font: &'a SfntFont) -> Tables<'a> {
        let t = |tag| font.table(tag).unwrap_or(&[]);
        let changes = if font.regions.is_empty() { None } else { vary::store(t(b"GDEF")) };
        Tables { gsub: t(b"GSUB"), gpos: t(b"GPOS"), gdef: t(b"GDEF"), kern: t(b"kern"), changes: changes.unwrap_or(&[]), font }
    }

    pub fn advance(&self, gid: u32) -> f32 {
        self.font.advance_width(gid as u16).unwrap_or(0) as f32
    }

    /// Sets the class of a glyph, from the table or else from its character.
    pub fn classify(&self, g: &mut Glyph, mark: bool) {
        let t = u16_at(self.gdef, 4);
        g.class = if t != 0 { class(from(self.gdef, t), g.gid) as u8 } else if mark { MARK } else { BASE };
        let m = u16_at(self.gdef, 10);
        g.attach = if m != 0 && g.class == MARK { class(from(self.gdef, m), g.gid) as u8 } else { 0 };
    }

    pub fn has_classes(&self) -> bool {
        u16_at(self.gdef, 4) != 0
    }

    /// The scripts of a table.
    pub fn has_script(table: &[u8], tag: &[u8; 4]) -> bool {
        let s = from(table, u16_at(table, 4));
        !table.is_empty() && (0..u16_at(s, 0)).any(|i| s.get(2 + 6 * i..6 + 6 * i) == Some(tag))
    }

    /// The features of a script (the first of `scripts` that is there) and
    /// language: tag and lookups.
    pub fn features(table: &[u8], scripts: &[[u8; 4]], lang: &[u8; 4]) -> Vec<([u8; 4], Vec<u16>)> {
        if table.len() < 10 {
            return Vec::new();
        }
        let (s, f) = (from(table, u16_at(table, 4)), from(table, u16_at(table, 6)));
        let find = |d: &[u8], at: usize, tag: &[u8; 4]| (0..u16_at(d, at)).find(|i| d.get(at + 2 + 6 * i..at + 6 + 6 * i) == Some(tag)).map(|i| u16_at(d, at + 6 + 6 * i));
        let Some(script) = scripts.iter().find_map(|t| find(s, 0, t)) else { return Vec::new() };
        let script = from(s, script);
        let sys = find(script, 2, lang).unwrap_or(u16_at(script, 0));
        if sys == 0 {
            return Vec::new();
        }
        let sys = from(script, sys);
        let feature = |i: usize| -> Option<([u8; 4], Vec<u16>)> {
            let r = f.get(2 + 6 * i..8 + 6 * i).filter(|_| i < u16_at(f, 0))?;
            let t = from(f, u16_at(r, 4));
            Some((r[..4].try_into().unwrap(), (0..u16_at(t, 2).min(t.len() / 2).min(4096)).map(|k| u16_at(t, 4 + 2 * k) as u16).collect()))
        };
        let mut v: Vec<_> = (0..u16_at(sys, 4).min(sys.len() / 2).min(1024)).filter_map(|i| feature(u16_at(sys, 6 + 2 * i))).collect();
        // One that is always on.
        if u16_at(sys, 2) != 0xFFFF {
            v.extend(feature(u16_at(sys, 2)).map(|f| (*b"rlig", f.1)));
        }
        v
    }

    /// What a lookup starts with.
    pub fn digest(&self, pos: bool, i: u16) -> Digest {
        let mut d = Digest::default();
        let Some(l) = Lookup::find(if pos { self.gpos } else { self.gsub }, pos, i) else { return d };
        for s in l.subs() {
            // All have their coverage here, but for contexts by coverage.
            let context = l.kind == if pos { 7 } else { 5 };
            let chain = l.kind == if pos { 8 } else { 6 };
            let at = match u16_at(s, 0) {
                3 if context => u16_at(s, 6),
                3 if chain => u16_at(s, 6 + 2 * u16_at(s, 2)),
                _ => u16_at(s, 2),
            };
            d.add_coverage(from(s, at));
        }
        d
    }

    /// Runs lookups over glyphs, one after the other.
    pub fn apply(&self, pos: bool, uses: &[Use], g: &mut Vec<Glyph>, rtl: bool) {
        let table = if pos { self.gpos } else { self.gsub };
        // Subtables that may be tried on this text: far more than fonts need.
        let mut tries = (1 << 22) + g.len() * 4096;
        for u in uses {
            if tries == 0 {
                return;
            }
            let all = g.iter().fold(Digest::default(), |d, g| d.join(Digest::of(g.gid)));
            if !u.digest.may_have(all) {
                continue;
            }
            let Some(l) = Lookup::find(table, pos, u.lookup) else { continue };
            let mut r = Run { t: *self, table, pos, g, rtl, mask: u.mask, value: u.value, syllables: u.syllables, joiners: u.joiners, depth: 0, budget: 0, tries: &mut tries };
            r.budget = 64 * r.g.len() + 1024;
            if l.kind == 8 && !pos {
                for i in (0..r.g.len()).rev() {
                    if r.g[i].mask & u.mask != 0 && !r.skipped(&l, i) {
                        r.at(&l, i);
                    }
                }
                continue;
            }
            let mut i = 0;
            while i < r.g.len() {
                if r.g[i].mask & u.mask != 0 && u.digest.may_have(Digest::of(r.g[i].gid)) && !r.skipped(&l, i) {
                    if let Some(n) = r.at(&l, i) {
                        i = if pos { n.max(i + 1) } else { n };
                        if r.budget == 0 || r.g.len() > 1 << 20 {
                            break;
                        }
                        r.budget -= 1;
                        continue;
                    }
                }
                i += 1;
            }
        }
    }

    /// Pairs of the old `kern` table.
    pub fn kern_pairs(&self, g: &mut [Glyph], mask: u32) {
        let d = self.kern;
        let (mut p, n) = (4, u16_at(d, 2));
        if u16_at(d, 0) != 0 {
            return;
        }
        let mut subs = Vec::new();
        for _ in 0..n.min(16) {
            let s = from(d, p);
            let len = if n == 1 { s.len() } else { u16_at(s, 2) };
            // Horizontal kerning as pairs.
            if u16_at(s, 4) & 0xFF07 == 1 {
                subs.push(s.get(14..14 + 6 * u16_at(s, 6)).unwrap_or(from(s, 14)));
            }
            p += len.max(6);
        }
        let mut last = None;
        for i in 0..g.len() {
            if g[i].class == MARK {
                continue;
            }
            if let Some(k) = last.replace(i) {
                let key = (g[k].gid as usize) << 16 | g[i].gid as usize;
                for s in &subs {
                    let (mut lo, mut hi) = (0, s.len() / 6);
                    while lo < hi {
                        let m = (lo + hi) / 2;
                        match u32_at(s, 6 * m) {
                            v if v == key => {
                                if g[k].mask & mask != 0 {
                                    g[k].adv += i16_at(s, 6 * m + 4);
                                }
                                break;
                            }
                            v if v < key => lo = m + 1,
                            _ => hi = m,
                        }
                    }
                }
            }
        }
    }

    /// Turns what hangs on other glyphs into offsets from their own places.
    pub fn attach(g: &mut [Glyph], rtl: bool) {
        for i in 0..g.len() {
            Self::settle(g, i, rtl, 0);
        }
    }

    fn settle(g: &mut [Glyph], i: usize, rtl: bool, depth: u32) {
        let chain = std::mem::take(&mut g[i].chain);
        let j = i as i64 + chain as i64;
        if chain == 0 || j < 0 || j >= g.len() as i64 || depth > 64 {
            return;
        }
        let j = j as usize;
        Self::settle(g, j, rtl, depth + 1);
        g[i].dy += g[j].dy;
        if g[i].mark {
            g[i].dx += g[j].dx;
            if j < i {
                // The mark stands after its base and what is between.
                if rtl {
                    g[i].dx += g[j + 1..=i].iter().map(|g| g.adv).sum::<f32>();
                } else {
                    g[i].dx -= g[j..i].iter().map(|g| g.adv).sum::<f32>();
                }
            }
        }
    }
}

struct Lookup<'a> {
    kind: usize,
    flags: u32,
    d: &'a [u8],
    extension: usize,
}

impl<'a> Lookup<'a> {
    fn find(table: &'a [u8], pos: bool, i: u16) -> Option<Lookup<'a>> {
        let list = from(table, u16_at(table, 8));
        if table.is_empty() || i as usize >= u16_at(list, 0) {
            return None;
        }
        let d = from(list, u16_at(list, 2 + 2 * i as usize));
        let extension = if pos { 9 } else { 7 };
        let mut kind = u16_at(d, 0);
        if kind == extension {
            kind = u16_at(from(d, u16_at(d, 6)), 2);
        }
        let mut flags = u16_at(d, 2) as u32;
        if flags & 0x10 != 0 {
            flags |= (u16_at(d, 6 + 2 * u16_at(d, 4)) as u32) << 16;
        }
        Some(Lookup { kind, flags, d, extension })
    }

    fn subs(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
        // As many as there is room for, and as any font has.
        (0..u16_at(self.d, 4).min(self.d.len() / 2).min(4096)).map(|k| {
            let s = from(self.d, u16_at(self.d, 6 + 2 * k));
            if u16_at(self.d, 0) == self.extension { from(s, u32_at(s, 4)) } else { s }
        })
    }
}

struct Run<'a, 'g> {
    t: Tables<'a>,
    table: &'a [u8],
    pos: bool,
    g: &'g mut Vec<Glyph>,
    rtl: bool,
    mask: u32,
    value: u16,
    syllables: bool,
    joiners: bool,
    depth: u32,
    budget: usize,
    tries: &'g mut usize,
}

type Matched = Vec<usize>;

impl<'a> Run<'a, '_> {
    /// Whether the lookup does not see a glyph.
    fn skipped(&self, l: &Lookup, i: usize) -> bool {
        let (g, f) = (&self.g[i], l.flags);
        if f & 0xFF1E == 0 {
            return false;
        }
        match g.class {
            BASE => f & 2 != 0,
            LIGATURE => f & 4 != 0,
            MARK => {
                if f & 8 != 0 {
                    return true;
                }
                if f & 0x10 != 0 {
                    let sets = from(self.t.gdef, u16_at(self.t.gdef, 12));
                    let k = (f >> 16) as usize;
                    return k >= u16_at(sets, 2) || coverage(from(sets, u32_at(sets, 4 + 4 * k)), g.gid).is_none();
                }
                f & 0xFF00 != 0 && (f >> 8 & 0xFF) as u8 != g.attach
            }
            _ => false,
        }
    }

    /// The next glyph in a direction that the lookup sees, if it is one
    /// that `test` takes.
    fn step(&self, l: &Lookup, i: usize, back: bool, context: bool, test: &dyn Fn(&Glyph) -> bool) -> Option<usize> {
        let mut j = i;
        loop {
            j = if back { j.checked_sub(1)? } else { j + 1 };
            let g = self.g.get(j)?;
            if self.skipped(l, j) {
                continue;
            }
            if self.syllables && g.syllable != self.g[i].syllable {
                return None;
            }
            if (context || g.mask & self.mask != 0) && test(g) {
                return Some(j);
            }
            // Joiners are only seen by those who ask for them.
            let joiner = !g.substituted && (g.c == 0x200D && (context || self.pos || !self.joiners) || g.c == 0x200C && (self.pos || context && !self.joiners));
            if !joiner {
                return None;
            }
        }
    }

    /// Applies a lookup at a glyph; returns where to go on.
    fn at(&mut self, l: &Lookup<'a>, i: usize) -> Option<usize> {
        let gid = self.g[i].gid;
        for s in l.subs() {
            *self.tries = self.tries.checked_sub(1)?;
            let found = if self.pos { self.position(l, s, i, gid) } else { self.substitute(l, s, i, gid) };
            if found.is_some() {
                return found;
            }
        }
        None
    }

    fn set(&mut self, i: usize, gid: usize) {
        let g = &mut self.g[i];
        g.gid = gid as u32;
        g.substituted = true;
        if self.t.has_classes() {
            self.t.classify(&mut self.g[i], false);
        }
    }

    fn substitute(&mut self, l: &Lookup, s: &'a [u8], i: usize, gid: u32) -> Option<usize> {
        let k = if matches!(l.kind, 5 | 6) { 0 } else { coverage(from(s, u16_at(s, 2)), gid)? };
        match (l.kind, u16_at(s, 0)) {
            (1, 1) => {
                self.set(i, (gid as usize + u16_at(s, 4)) & 0xFFFF);
                Some(i + 1)
            }
            (1, 2) => {
                self.set(i, (k < u16_at(s, 4)).then(|| u16_at(s, 6 + 2 * k))?);
                Some(i + 1)
            }
            (2, 1) => {
                let q = from(s, (k < u16_at(s, 4)).then(|| u16_at(s, 6 + 2 * k))?);
                let n = u16_at(q, 0);
                if n == 0 {
                    self.g.remove(i);
                    return Some(i);
                }
                let whole = self.g[i].clone();
                for m in 1..n {
                    self.g.insert(i + m, Glyph { multiplied: true, lig: 0, comp: 0, ..whole.clone() });
                }
                for m in 0..n {
                    self.set(i + m, u16_at(q, 2 + 2 * m));
                    self.g[i + m].multiplied = n > 1 || whole.multiplied;
                    if n > 1 && whole.class == LIGATURE {
                        self.g[i + m].class = BASE;
                    }
                }
                Some(i + n)
            }
            (3, 1) => {
                let q = from(s, (k < u16_at(s, 4)).then(|| u16_at(s, 6 + 2 * k))?);
                let v = (self.value.max(1) as usize - 1).min(u16_at(q, 0).checked_sub(1)?);
                self.set(i, u16_at(q, 2 + 2 * v));
                Some(i + 1)
            }
            (4, 1) => {
                let set = from(s, (k < u16_at(s, 4)).then(|| u16_at(s, 6 + 2 * k))?);
                for v in 0..u16_at(set, 0) {
                    let lig = from(set, u16_at(set, 2 + 2 * v));
                    let n = u16_at(lig, 2);
                    let mut at = vec![i];
                    while at.len() < n {
                        let want = u16_at(lig, 2 + 2 * at.len()) as u32;
                        let last = at[at.len() - 1];
                        // Marks of different parts of a ligature do not join.
                        let (lig, comp) = (self.g[i].lig, self.g[i].comp);
                        match self.step(l, last, false, false, &|g| g.gid == want && !(comp > 0 && g.comp > 0 && (g.lig, g.comp) != (lig, comp))) {
                            Some(j) => at.push(j),
                            None => break,
                        }
                    }
                    if at.len() == n && n > 0 {
                        self.join(&at, u16_at(lig, 0));
                        return Some(i + 1);
                    }
                }
                None
            }
            (5 | 6, _) => self.context(l, s, i, l.kind == 6),
            (8, 1) => {
                let n = u16_at(s, 4);
                let (mut back, mut ahead) = (i, i);
                for b in 0..n {
                    let c = from(s, u16_at(s, 6 + 2 * b));
                    back = self.step(l, back, true, true, &|g| coverage(c, g.gid).is_some())?;
                }
                let q = 6 + 2 * n;
                let m = u16_at(s, q);
                for b in 0..m {
                    let c = from(s, u16_at(s, q + 2 + 2 * b));
                    ahead = self.step(l, ahead, false, true, &|g| coverage(c, g.gid).is_some())?;
                }
                let q = q + 2 + 2 * m;
                self.set(i, (k < u16_at(s, q)).then(|| u16_at(s, q + 2 + 2 * k))?);
                Some(i + 1)
            }
            _ => None,
        }
    }

    /// Makes a ligature of glyphs, and keeps what is known of the marks
    /// between and after them.
    fn join(&mut self, at: &[usize], gid: usize) {
        let i = at[0];
        let marks = at.iter().all(|&k| self.g[k].class == MARK);
        let on_base = !marks && at[1..].iter().all(|&k| self.g[k].class == MARK) && self.g[i].class != MARK;
        let real = !marks && !on_base;
        let id = if real { self.g.iter().map(|g| g.lig).max().unwrap_or(0).wrapping_add(1).max(1) } else { self.g[i].lig };
        let parts = |g: &Glyph| if g.ligated && g.parts > 0 { g.parts } else { 1 };
        let mut last = (self.g[i].lig, parts(&self.g[i]));
        let mut so_far = last.1;
        let shift = |g: &mut Glyph, so_far: u8, last: u8| {
            let own = if g.comp == 0 { last } else { g.comp };
            g.comp = so_far - last + own.min(last);
        };
        for w in at.windows(2) {
            for k in w[0] + 1..w[1] {
                if real {
                    shift(&mut self.g[k], so_far, last.1);
                    self.g[k].lig = id;
                }
            }
            let g = &self.g[w[1]];
            last = (g.lig, parts(g));
            so_far = so_far.saturating_add(last.1);
        }
        if !marks && last.0 != 0 {
            for k in at[at.len() - 1] + 1..self.g.len() {
                let g = &mut self.g[k];
                if g.lig != last.0 || g.comp == 0 {
                    break;
                }
                shift(g, so_far, last.1);
                g.lig = id;
            }
        }
        let cluster = at.iter().map(|&k| self.g[k].cluster).min().unwrap();
        self.set(i, gid);
        let known = self.t.has_classes();
        let g = &mut self.g[i];
        g.cluster = cluster;
        g.ligated = true;
        g.multiplied = false;
        if real {
            (g.lig, g.comp, g.parts) = (id, 0, so_far);
            if !known {
                g.class = LIGATURE;
            }
        }
        for &k in at[1..].iter().rev() {
            self.g.remove(k);
        }
    }

    fn sequence(&self, l: &Lookup, i: usize, n: usize, back: bool, context: bool, test: &dyn Fn(usize, &Glyph) -> bool) -> Option<Matched> {
        let mut v = Vec::with_capacity(n);
        let mut at = i;
        for k in 0..n {
            at = self.step(l, at, back, context, &|g| test(k, g))?;
            v.push(at);
        }
        Some(v)
    }

    /// Contexts, also chained ones: what is before, what it is, and what
    /// comes after.
    fn context(&mut self, l: &Lookup, s: &'a [u8], i: usize, chain: bool) -> Option<usize> {
        let gid = self.g[i].gid;
        let format = u16_at(s, 0);
        // Counts and arrays of one rule: before, input (without the first),
        // after, and the records.
        let split = |r: &'a [u8], rest: usize| -> [(&'a [u8], usize); 4] {
            let mut p = 0;
            let mut next = |less: usize| {
                let n = u16_at(r, p).saturating_sub(less);
                let d = from(r, p + 2);
                p += 2 + 2 * n;
                (d, n)
            };
            if chain {
                let before = next(0);
                let input = next(rest);
                let after = next(0);
                let n = u16_at(r, p);
                [before, input, after, (from(r, p + 2), n)]
            } else {
                let input = u16_at(r, 0).saturating_sub(rest);
                let d = from(r, 4);
                [(&[], 0), (d, input), (&[], 0), (from(d, 2 * input), u16_at(r, 2))]
            }
        };
        if format == 3 {
            let [before, input, after, records] = split(from(s, 2), 0);
            let covers = |d: &'a [u8], k: usize, g: &Glyph| coverage(from(s, u16_at(d, 2 * k)), g.gid).is_some();
            if input.1 == 0 || !covers(input.0, 0, &self.g[i]) {
                return None;
            }
            let found = self.sequence(l, i, input.1 - 1, false, false, &|k, g| covers(input.0, k + 1, g))?;
            let end = found.last().copied().unwrap_or(i);
            self.sequence(l, i, before.1, true, true, &|k, g| covers(before.0, k, g))?;
            self.sequence(l, end, after.1, false, true, &|k, g| covers(after.0, k, g))?;
            return Some(self.nested(i, found, records));
        }
        let k = coverage(from(s, u16_at(s, 2)), gid)?;
        let classes = |k: usize| if format == 2 { from(s, u16_at(s, 4 + 2 * k)) } else { &[][..] };
        let (own, sets) = match (format, chain) {
            (1, _) => (k, 4),
            (2, false) => (class(classes(0), gid), 6),
            (2, true) => (class(classes(1), gid), 10),
            _ => return None,
        };
        if own >= u16_at(s, sets) {
            return None;
        }
        let set = match u16_at(s, sets + 2 + 2 * own) {
            0 => return None,
            o => from(s, o),
        };
        let same = |d: &'a [u8], k: usize, g: &Glyph, c: &[u8]| {
            let want = u16_at(d, 2 * k);
            if format == 1 { g.gid as usize == want } else { class(c, g.gid) == want }
        };
        let (cb, ci, ca) = if chain { (classes(0), classes(1), classes(2)) } else { (&[][..], classes(0), &[][..]) };
        for r in 0..u16_at(set, 0) {
            let [before, input, after, records] = split(from(set, u16_at(set, 2 + 2 * r)), 1);
            let Some(found) = self.sequence(l, i, input.1, false, false, &|k, g| same(input.0, k, g, ci)) else { continue };
            let end = found.last().copied().unwrap_or(i);
            if self.sequence(l, i, before.1, true, true, &|k, g| same(before.0, k, g, cb)).is_none() {
                continue;
            }
            if self.sequence(l, end, after.1, false, true, &|k, g| same(after.0, k, g, ca)).is_none() {
                continue;
            }
            return Some(self.nested(i, found, records));
        }
        None
    }

    /// Applies the lookups that a context asks for at its glyphs.
    fn nested(&mut self, i: usize, rest: Matched, (d, n): (&'a [u8], usize)) -> usize {
        let mut at: Vec<i64> = std::iter::once(i).chain(rest).map(|v| v as i64).collect();
        let mut end = at[at.len() - 1] + 1;
        if self.depth > 6 {
            return end as usize;
        }
        for r in 0..n {
            let (k, lookup) = (u16_at(d, 4 * r), u16_at(d, 4 * r + 2) as u16);
            if k >= at.len() || at[k] >= self.g.len() as i64 || self.budget == 0 {
                continue;
            }
            self.budget -= 1;
            let Some(l) = Lookup::find(self.table, self.pos, lookup) else { continue };
            let old = self.g.len() as i64;
            let p = at[k] as usize;
            if self.skipped(&l, p) {
                continue;
            }
            self.depth += 1;
            let mask = std::mem::replace(&mut self.mask, u32::MAX);
            let value = std::mem::replace(&mut self.value, 1);
            self.at(&l, p);
            (self.mask, self.value) = (mask, value);
            self.depth -= 1;
            let mut delta = self.g.len() as i64 - old;
            if delta == 0 {
                continue;
            }
            end += delta;
            if end <= at[k] {
                delta += at[k] - end;
                end = at[k];
            }
            if delta > 0 {
                let from = at[k];
                at[k + 1..].iter_mut().for_each(|a| *a += delta);
                for m in 0..delta {
                    at.insert(k + 1 + m as usize, from + 1 + m);
                }
            } else {
                let gone = (-delta as usize).min(at.len() - k - 1);
                at.drain(k + 1..k + 1 + gone);
                at[k + 1..].iter_mut().for_each(|a| *a += delta);
            }
        }
        (end.max(i as i64 + 1)) as usize
    }

    /// How a value of a font that was variable differs at its place, by
    /// the offset of its table in `base`.
    fn varied(&self, base: &[u8], at: usize) -> f32 {
        let d = from(base, at);
        if at == 0 || self.t.changes.is_empty() || u16_at(d, 4) != 0x8000 {
            return 0.0;
        }
        vary::delta(self.t.changes, &self.t.font.regions, (u16_at(d, 0), u16_at(d, 2))).unwrap_or(0.0).round()
    }

    /// Adds a value record to a glyph; `base` is what its offsets are from.
    fn value(&mut self, i: usize, d: &[u8], format: usize, base: &[u8]) {
        let mut p = 0;
        for bit in 0..4 {
            if format & 1 << bit != 0 {
                let mut v = i16_at(d, p);
                if format & 16 << bit != 0 {
                    // After the values, one for each that has it.
                    let k = (format & 15).count_ones() + (format >> 4 & (1 << bit) - 1).count_ones();
                    v += self.varied(base, u16_at(d, 2 * k as usize));
                }
                let g = &mut self.g[i];
                match bit {
                    0 => g.dx += v,
                    1 => g.dy += v,
                    2 => g.adv += v,
                    _ => {}
                }
                p += 2;
            }
        }
    }

    fn position(&mut self, l: &Lookup, s: &'a [u8], i: usize, gid: u32) -> Option<usize> {
        let anchor = |run: &Self, d: &[u8], at: usize| {
            let a = from(d, at);
            let (x, y) = (i16_at(a, 2), i16_at(a, 4));
            if u16_at(a, 0) == 3 { (x + run.varied(a, u16_at(a, 6)), y + run.varied(a, u16_at(a, 8))) } else { (x, y) }
        };
        let k = if matches!(l.kind, 7 | 8) { 0 } else { coverage(from(s, u16_at(s, 2)), gid)? };
        match (l.kind, u16_at(s, 0)) {
            (1, 1) => {
                self.value(i, from(s, 6), u16_at(s, 4), s);
                Some(i + 1)
            }
            (1, 2) => {
                let f = u16_at(s, 4);
                if k >= u16_at(s, 6) {
                    return None;
                }
                self.value(i, from(s, 8 + k * 2 * f.count_ones() as usize), f, s);
                Some(i + 1)
            }
            (2, format) => {
                let j = self.step(l, i, false, true, &|_| true)?;
                let next = self.g[j].gid;
                let (f1, f2) = (u16_at(s, 4), u16_at(s, 6));
                let (n1, n2) = (2 * f1.count_ones() as usize, 2 * f2.count_ones() as usize);
                let (d, base) = if format == 1 {
                    let set = from(s, (k < u16_at(s, 8)).then(|| u16_at(s, 10 + 2 * k))?);
                    let size = 2 + n1 + n2;
                    let (mut lo, mut hi) = (0, u16_at(set, 0));
                    loop {
                        if lo >= hi {
                            return None;
                        }
                        let m = (lo + hi) / 2;
                        let r = from(set, 2 + size * m);
                        match u16_at(r, 0) as u32 {
                            v if v == next => break (from(r, 2), set),
                            v if v < next => lo = m + 1,
                            _ => hi = m,
                        }
                    }
                } else {
                    let (a, b) = (class(from(s, u16_at(s, 8)), gid), class(from(s, u16_at(s, 10)), next));
                    let (na, nb) = (u16_at(s, 12), u16_at(s, 14));
                    if a >= na || b >= nb {
                        return None;
                    }
                    (from(s, 16 + (a * nb + b) * (n1 + n2)), s)
                };
                self.value(i, d, f1, base);
                self.value(j, from(d, n1), f2, base);
                Some(if f2 != 0 { j + 1 } else { j })
            }
            (3, 1) => {
                // The entry of this one meets the exit of the one before.
                let entry = u16_at(s, 6 + 4 * k);
                if entry == 0 {
                    return None;
                }
                let j = self.step(l, i, true, true, &|_| true)?;
                let m = coverage(from(s, u16_at(s, 2)), self.g[j].gid)?;
                let exit = u16_at(s, 8 + 4 * m);
                if exit == 0 {
                    return None;
                }
                let ((ex, ey), (nx, ny)) = (anchor(self, s, exit), anchor(self, s, entry));
                if self.rtl {
                    let d = ex + self.g[j].dx;
                    self.g[j].adv -= d;
                    self.g[j].dx -= d;
                    self.g[i].adv = nx + self.g[i].dx;
                } else {
                    self.g[j].adv = ex + self.g[j].dx;
                    let d = nx + self.g[i].dx;
                    self.g[i].adv -= d;
                    self.g[i].dx -= d;
                }
                // Which of the two stays on the line.
                let (child, parent, dy) = if l.flags & 1 == 0 { (i, j, ey - ny) } else { (j, i, ny - ey) };
                self.unchain(child, parent);
                let chain = parent as i32 - child as i32;
                if self.g[parent].chain == -chain {
                    self.g[parent].chain = 0;
                }
                let g = &mut self.g[child];
                (g.chain, g.mark, g.dy) = (chain, false, dy);
                Some(i + 1)
            }
            (4..=6, 1) => {
                // The glyph that the mark goes on.
                let mut j = i;
                let base = loop {
                    j = j.checked_sub(1)?;
                    let g = &self.g[j];
                    if self.syllables && g.syllable != self.g[i].syllable {
                        return None;
                    }
                    if l.kind == 6 {
                        if self.skipped(&Lookup { flags: l.flags & !0xE, ..*l }, j) {
                            continue;
                        }
                        break j;
                    }
                    if !g.substituted && matches!(g.c, 0x200C | 0x200D) {
                        continue;
                    }
                    // Marks are passed, and all but the first of glyphs
                    // that were one.
                    if g.class == MARK || g.multiplied && j > 0 && self.g[j - 1].multiplied && self.g[j - 1].cluster == g.cluster && self.covers(s, j - 1) && !self.covers(s, j) {
                        continue;
                    }
                    break j;
                };
                let b = coverage(from(s, u16_at(s, 4)), self.g[base].gid)?;
                let (m, g) = (&self.g[i], &self.g[base]);
                if l.kind == 6 {
                    if g.class != MARK {
                        return None;
                    }
                    let same = if m.lig == g.lig { m.lig == 0 || m.comp == g.comp } else { m.lig > 0 && m.comp == 0 || g.lig > 0 && g.comp == 0 };
                    if !same {
                        return None;
                    }
                }
                let classes = u16_at(s, 6);
                let marks = from(s, u16_at(s, 8));
                let bases = from(s, u16_at(s, 10));
                if k >= u16_at(marks, 0) || b >= u16_at(bases, 0) {
                    return None;
                }
                let (c, at) = (u16_at(marks, 2 + 4 * k), u16_at(marks, 4 + 4 * k));
                if c >= classes {
                    return None;
                }
                let (d, place) = if l.kind == 5 {
                    let lig = from(bases, u16_at(bases, 2 + 2 * b));
                    let n = u16_at(lig, 0).checked_sub(1)?;
                    let part = if m.lig > 0 && m.lig == g.lig && m.comp > 0 { (m.comp as usize - 1).min(n) } else { n };
                    (lig, u16_at(lig, 2 + 2 * (part * classes + c)))
                } else {
                    (bases, u16_at(bases, 2 + 2 * (b * classes + c)))
                };
                if place == 0 {
                    return None;
                }
                let ((bx, by), (mx, my)) = (anchor(self, d, place), anchor(self, marks, at));
                let g = &mut self.g[i];
                (g.dx, g.dy) = (bx - mx, by - my);
                g.chain = base as i32 - i as i32;
                g.mark = true;
                Some(i + 1)
            }
            (7 | 8, _) => self.context(l, s, i, l.kind == 8),
            _ => None,
        }
    }

    fn covers(&self, s: &[u8], i: usize) -> bool {
        coverage(from(s, u16_at(s, 4)), self.g[i].gid).is_some()
    }

    /// Turns the chain of a glyph around, for it to hang on another one.
    fn unchain(&mut self, i: usize, parent: usize) {
        let (mut i, parent) = (i, parent);
        let (mut chain, mut dy) = (std::mem::take(&mut self.g[i].chain), self.g[i].dy);
        while chain != 0 && !self.g[i].mark {
            let j = i as i64 + chain as i64;
            if j < 0 || j >= self.g.len() as i64 || j == parent as i64 {
                break;
            }
            let j = j as usize;
            let (next, ndy) = (self.g[j].chain, self.g[j].dy);
            self.g[j].chain = -chain;
            self.g[j].dy = -dy;
            (i, chain, dy) = (j, next, ndy);
        }
    }
}
