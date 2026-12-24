//! An HTTP/1.1 client over `std::net` and [`crate::crypt::tls`]: http and
//! https addresses, connections that are used again, redirects, cookies,
//! packed answers, a time limit, and rules for what may be reached. Web
//! pages load what they name with it; signatures reach time-stamp
//! authorities, OCSP responders and CRL servers.

use crate::crypt::tls::{self, TlsStream};
use crate::crypt::x509;
use crate::js::regex::Regex;
use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------------
// Addresses

/// An http or https address.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Url {
    pub tls: bool,
    /// In lower case and ASCII; an IPv6 address has its brackets.
    pub host: String,
    pub port: u16,
    /// With the query.
    pub path: String,
    /// `name:word` before the host, as Basic authentication takes it.
    pub user: Option<String>,
}

impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.origin(), self.path)
    }
}

fn usual_port(tls: bool) -> u16 {
    if tls { 443 } else { 80 }
}

/// Writes what an address cannot hold as `%20` and the like.
fn escape(s: &str, more: &[u8]) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b <= b' ' || b >= 0x7F || matches!(b, b'"' | b'<' | b'>') || more.contains(&b) {
            out += &format!("%{b:02X}");
        } else {
            out.push(b as char);
        }
    }
    out
}

/// Text with `%20` and the like.
pub fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match s.get(i + 1..i + 3).filter(|_| b[i] == b'%').and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A label of a host name in the letters that DNS takes (RFC 3492).
fn punycode(label: &str) -> String {
    let c: Vec<u32> = label.chars().map(|c| c as u32).collect();
    let mut out: String = label.chars().filter(char::is_ascii).collect();
    let basic = out.len() as u32;
    if basic as usize == c.len() {
        return out;
    }
    if basic > 0 {
        out.push('-');
    }
    let (mut n, mut delta, mut bias, mut done) = (128u32, 0u32, 72u32, basic);
    while (done as usize) < c.len() {
        let Some(m) = c.iter().copied().filter(|x| *x >= n).min() else { break };
        delta = delta.wrapping_add((m - n).wrapping_mul(done + 1));
        n = m;
        for &x in &c {
            if x < n {
                delta = delta.wrapping_add(1);
            }
            if x == n {
                let (mut q, mut k) = (delta, 36);
                loop {
                    let t = (k as i64 - bias as i64).clamp(1, 26) as u32;
                    let digit = |d: u32| (if d < 26 { b'a' + d as u8 } else { b'0' + (d - 26) as u8 }) as char;
                    if q < t {
                        out.push(digit(q));
                        break;
                    }
                    out.push(digit(t + (q - t) % (36 - t)));
                    q = (q - t) / (36 - t);
                    k += 36;
                }
                delta /= if done == basic { 700 } else { 2 };
                delta += delta / (done + 1);
                let mut k = 0;
                while delta > 455 {
                    delta /= 35;
                    k += 36;
                }
                bias = k + 36 * delta / (delta + 38);
                delta = 0;
                done += 1;
            }
        }
        delta = delta.wrapping_add(1);
        n += 1;
    }
    format!("xn--{out}")
}

/// An IPv4 address in any of the ways that browsers read: `127.1`,
/// `0x7f000001`. `None` when the host is no number at all.
fn number_host(h: &str) -> Option<Result<Ipv4Addr, ()>> {
    let parts: Vec<&str> = h.strip_suffix('.').unwrap_or(h).split('.').collect();
    let read = |p: &str| match p.strip_prefix("0x") {
        Some("") => Some(0),
        Some(x) => u64::from_str_radix(x, 16).ok(),
        None if p.len() > 1 && p.starts_with('0') => u64::from_str_radix(p, 8).ok(),
        None => p.parse::<u64>().ok().filter(|_| p.bytes().all(|b| b.is_ascii_digit())),
    };
    let last = parts.last()?;
    if read(last).is_none() && (last.is_empty() || !last.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let made = || {
        let n: Vec<u64> = parts.iter().map(|p| read(p)).collect::<Option<_>>()?;
        let (last, first) = n.split_last()?;
        if first.len() > 3 || first.iter().any(|v| *v > 255) || *last >= 1 << (8 * (4 - first.len())) {
            return None;
        }
        Some(Ipv4Addr::from(first.iter().enumerate().fold(*last as u32, |a, (i, v)| a | (*v as u32) << (24 - 8 * i))))
    };
    Some(made().ok_or(()))
}

impl Url {
    /// Reads an address as browsers do.
    pub fn parse(text: &str) -> Result<Url, String> {
        let bad = |why: &str| Err(format!("'{}' is no http or https address{why}", text.trim()));
        let s: String = text.trim_matches(|c: char| c <= ' ').chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
        let Some((scheme, rest)) = s.split_once(':') else { return bad("") };
        let tls = match scheme.to_ascii_lowercase().as_str() {
            "http" => false,
            "https" => true,
            _ => return bad(""),
        };
        let rest = rest.trim_start_matches(['/', '\\']);
        let (place, path) = rest.split_at(rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len()));
        let (user, place) = place.rsplit_once('@').map_or((None, place), |(u, p)| (Some(unescape(u)), p));
        let (host, port) = match place.rsplit_once(':') {
            Some((h, p)) if !p.contains(']') => (h, match p.parse::<u16>() {
                Ok(p) => p,
                Err(_) if p.is_empty() => usual_port(tls),
                Err(_) => return bad(": its port is wrong"),
            }),
            _ => (place, usual_port(tls)),
        };
        let host = if let Some(v6) = host.strip_prefix('[') {
            match v6.strip_suffix(']').and_then(|a| a.parse::<Ipv6Addr>().ok()) {
                Some(a) => format!("[{a}]"),
                None => return bad(": its host is wrong"),
            }
        } else {
            let h = unescape(host).to_lowercase().replace(['\u{3002}', '\u{FF0E}', '\u{FF61}'], ".");
            let h = h.split('.').map(|l| if l.is_ascii() { l.to_string() } else { punycode(l) }).collect::<Vec<_>>().join(".");
            if h.is_empty() || h.len() > 254 || h.bytes().any(|b| b <= b' ' || b >= 0x7F || b"#%/:<>?@[\\]^|\"`{}".contains(&b)) {
                return bad(": its host is wrong");
            }
            match number_host(&h) {
                None => h,
                Some(Ok(a)) => a.to_string(),
                Some(Err(())) => return bad(": its host is wrong"),
            }
        };
        let path = path.split('#').next().unwrap_or("");
        let (path, query) = path.split_once('?').map_or((path, None), |(p, q)| (p, Some(q)));
        let mut parts: Vec<String> = Vec::new();
        let path = path.replace('\\', "/");
        let all: Vec<&str> = path.strip_prefix('/').unwrap_or(&path).split('/').collect();
        for (i, p) in all.iter().enumerate() {
            let last = i + 1 == all.len();
            match p.to_ascii_lowercase().replace("%2e", ".").as_str() {
                "." => {
                    if last {
                        parts.push(String::new());
                    }
                }
                ".." => {
                    parts.pop();
                    if last {
                        parts.push(String::new());
                    }
                }
                _ => parts.push(escape(p, b"`{}")),
            }
        }
        let mut path = format!("/{}", parts.join("/"));
        if let Some(q) = query {
            path.push('?');
            path += &escape(q, b"'");
        }
        Ok(Url { tls, host, port, path, user })
    }

    /// The address that `href` names on the page at this one. `None` when it
    /// is something else than http.
    pub fn join(&self, href: &str) -> Option<Url> {
        let href = href.trim_matches(|c: char| c <= ' ');
        let scheme = href.find(':').map(|i| &href[..i]).filter(|s| s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b)));
        if let Some(s) = scheme {
            // `https:page` is a page next to this one.
            let own = s.eq_ignore_ascii_case(if self.tls { "https" } else { "http" });
            return match href[s.len() + 1..].starts_with(['/', '\\']) || !own {
                true => Url::parse(href).ok(),
                false => self.join(&href[s.len() + 1..]),
            };
        }
        let first = |c: char| matches!(c, '/' | '\\');
        if href.starts_with(first) && href[1..].starts_with(first) {
            return Url::parse(&format!("{}:{href}", if self.tls { "https" } else { "http" })).ok();
        }
        let own = self.path.split('?').next().unwrap_or("/");
        let path = match href.chars().next() {
            None | Some('#') => return Some(self.clone()),
            Some('?') => format!("{own}{href}"),
            Some('/' | '\\') => href.to_string(),
            _ => format!("{}{href}", &own[..own.rfind('/').map_or(0, |i| i + 1)]),
        };
        let mut u = Url::parse(&format!("{}{path}", self.origin())).ok()?;
        u.user.clone_from(&self.user);
        Some(u)
    }

    /// The address without its path.
    pub fn origin(&self) -> String {
        format!("{}://{}", if self.tls { "https" } else { "http" }, self.place())
    }

    /// The host, and the port when it is not the usual one.
    pub fn place(&self) -> String {
        if self.port == usual_port(self.tls) { self.host.clone() } else { format!("{}:{}", self.host, self.port) }
    }

    /// Whether the host is a domain or lies within it.
    pub fn within(&self, domain: &str) -> bool {
        let d = domain.trim().trim_start_matches("*.").trim_matches('.').to_ascii_lowercase();
        let h = self.host.trim_end_matches('.');
        !d.is_empty() && (h == d || h.strip_suffix(&d).is_some_and(|r| r.ends_with('.') && h.parse::<IpAddr>().is_err()))
    }
}

// ---------------------------------------------------------------------------
// What may be reached

/// Which addresses may be reached. An address that `allow` names may lie in
/// a private network even when these are denied.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    /// When there are any, one has to match.
    pub allow: Vec<Regex>,
    pub deny: Vec<Regex>,
    pub no_private: bool,
    pub no_public: bool,
}

/// Whether an address is one of the internet.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let [b, c, d, _] = a.octets();
            !(a.is_private() || a.is_loopback() || a.is_link_local() || a.is_documentation() || b == 0 || b >= 224 || b == 100 && c & 0xC0 == 64 || b == 192 && c == 0 && d == 0 || b == 198 && c & 0xFE == 18)
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            // Addresses that stand for one of the older kind.
            let old = |hi: u16, lo: u16| is_public(IpAddr::V4(Ipv4Addr::from((hi as u32) << 16 | lo as u32)));
            match s {
                [0, 0, 0, 0, 0, 0xFFFF | 0, hi, lo] => old(hi, lo),
                [0x64, 0xFF9B, 0, 0, 0, 0, hi, lo] => old(hi, lo),
                [0x2002, hi, lo, ..] => old(hi, lo),
                [0x2001, 0..=0x1FF, ..] | [0x2001, 0xDB8, ..] => false,
                _ => s[0] & 0xE000 == 0x2000,
            }
        }
    }
}

impl Rules {
    /// Whether the address is on the list of allowed ones.
    fn words(&self, url: &Url) -> Result<bool, Trouble> {
        let text = url.to_string();
        let denied = || Err(Trouble::Denied(text.clone()));
        if text.len() > 32 << 10 {
            return denied();
        }
        let listed = self.allow.iter().any(|r| r.decide(&text) == Some(true));
        // A rule that takes too long to decide does not let anything through.
        if !self.allow.is_empty() && !listed || self.deny.iter().any(|r| r.decide(&text) != Some(false)) {
            return denied();
        }
        Ok(listed)
    }

    fn takes(&self, ip: IpAddr, listed: bool) -> bool {
        listed || if is_public(ip) { !self.no_public } else { !self.no_private }
    }

    /// Where the address leads, if it may be reached.
    pub fn check(&self, url: &Url) -> Result<Vec<SocketAddr>, Trouble> {
        let listed = self.words(url)?;
        let host = url.host.trim_matches(['[', ']']);
        let all: Vec<SocketAddr> = (host, url.port).to_socket_addrs().map(|a| a.collect()).unwrap_or_default();
        if all.is_empty() {
            return Err(Trouble::NoHost(host.to_string()));
        }
        if all.iter().any(|a| !self.takes(a.ip(), listed)) {
            return Err(Trouble::Denied(url.to_string()));
        }
        Ok(all)
    }
}

/// Why something could not be loaded.
#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    /// The rules do not let this address be reached.
    Denied(String),
    /// The host has no address.
    NoHost(String),
    /// Nothing listens there, or no way leads there.
    Refused(String),
    /// The other side ended the connection before the answer did.
    Dropped,
    /// It took too long.
    Late,
    /// The other side cannot be trusted, or does not speak TLS as we do.
    Tls(String),
    /// The answer makes no sense or is too large.
    Broken(String),
}

/// What the message of [`Trouble::Denied`] has in it.
pub const DENIED: &str = "may not be reached from here";

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Trouble::Denied(u) => write!(f, "{u} {DENIED}"),
            Trouble::NoHost(h) => write!(f, "the host '{h}' does not resolve"),
            Trouble::Refused(w) => write!(f, "{w}"),
            Trouble::Dropped => write!(f, "the connection was dropped"),
            Trouble::Late => write!(f, "the answer took too long"),
            Trouble::Tls(w) | Trouble::Broken(w) => write!(f, "{w}"),
        }
    }
}

impl From<Error> for Trouble {
    fn from(e: Error) -> Trouble {
        match e.kind() {
            ErrorKind::TimedOut | ErrorKind::WouldBlock => Trouble::Late,
            ErrorKind::InvalidData => Trouble::Tls(e.to_string()),
            ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe | ErrorKind::NotConnected => Trouble::Dropped,
            _ => Trouble::Broken(e.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Connections

/// A socket that is read and written until a point in time.
struct Timed {
    sock: TcpStream,
    until: Instant,
}

impl Timed {
    fn left(&self) -> std::io::Result<Option<Duration>> {
        let d = self.until.saturating_duration_since(Instant::now());
        if d.is_zero() { Err(ErrorKind::TimedOut.into()) } else { Ok(Some(d)) }
    }
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.sock.set_read_timeout(self.left()?)?;
        self.sock.read(buf)
    }
}

impl Write for Timed {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.sock.set_write_timeout(self.left()?)?;
        self.sock.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

enum Wire {
    Plain(Timed),
    Tls(Box<TlsStream<Timed>>),
}

impl Wire {
    fn socket(&mut self) -> &mut Timed {
        match self {
            Wire::Plain(t) => t,
            Wire::Tls(t) => t.get_mut(),
        }
    }
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Wire::Plain(t) => t.read(buf),
            Wire::Tls(t) => t.read(buf),
        }
    }
}

impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Wire::Plain(t) => t.write(buf),
            Wire::Tls(t) => t.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A connection that is open, and where it leads.
struct Line {
    origin: String,
    ip: IpAddr,
    wire: BufReader<Wire>,
}

// ---------------------------------------------------------------------------
// Cookies

#[derive(Clone, Debug, PartialEq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    /// Not for hosts within the domain.
    pub only: bool,
    pub path: String,
    pub secure: bool,
    /// Unix time.
    pub until: Option<i64>,
}

impl Cookie {
    /// Reads the header `Set-Cookie` of an answer (RFC 6265).
    fn read(header: &str, from: &Url) -> Option<Cookie> {
        let mut parts = header.split(';').map(str::trim);
        let (name, value) = parts.next()?.split_once('=')?;
        let own = from.path.split('?').next().unwrap_or("/");
        let path = own[..own.rfind('/').unwrap_or(0)].to_string();
        let mut c = Cookie { name: name.trim().into(), value: value.trim().into(), domain: from.host.clone(), only: true, path: if path.is_empty() { "/".into() } else { path }, secure: false, until: None };
        let mut lasts = false;
        for p in parts {
            let (k, v) = p.split_once('=').map_or((p, ""), |(k, v)| (k.trim(), v.trim()));
            match k.to_ascii_lowercase().as_str() {
                "domain" if !v.trim_matches('.').is_empty() => {
                    // Only for its own domain, and none for a whole country.
                    if !from.within(v) || !v.trim_matches('.').contains('.') && from.host != v {
                        return None;
                    }
                    (c.domain, c.only) = (v.trim_matches('.').to_ascii_lowercase(), false);
                }
                "path" if v.starts_with('/') => c.path = v.into(),
                "secure" => c.secure = true,
                "max-age" => {
                    if let Ok(n) = v.parse::<i64>() {
                        (c.until, lasts) = (Some(x509::now().saturating_add(n)), true);
                    }
                }
                "expires" if !lasts => c.until = http_date(v),
                _ => {}
            }
        }
        (!c.name.is_empty()).then_some(c)
    }

    fn is_for(&self, url: &Url) -> bool {
        let path = url.path.split('?').next().unwrap_or("/");
        let below = path == self.path || path.strip_prefix(&self.path[..]).is_some_and(|r| self.path.ends_with('/') || r.starts_with('/'));
        (if self.only { self.domain == url.host } else { url.within(&self.domain) }) && below && (!self.secure || url.tls) && self.until.is_none_or(|t| t > x509::now())
    }
}

/// `Wed, 21 Oct 2015 07:28:00 GMT` as Unix time.
fn http_date(s: &str) -> Option<i64> {
    let (mut day, mut month, mut year, mut time) = (None, None, None, None);
    for w in s.split(|c: char| !c.is_ascii_alphanumeric() && c != ':').filter(|w| !w.is_empty()) {
        if w.contains(':') {
            let t: Vec<i64> = w.split(':').filter_map(|v| v.parse().ok()).collect();
            time = (t.len() == 3).then(|| t[0] * 3600 + t[1] * 60 + t[2]);
        } else if let Ok(n) = w.parse::<i64>() {
            if day.is_none() { day = Some(n) } else { year = Some(if n < 70 { n + 2000 } else if n < 100 { n + 1900 } else { n }) }
        } else if let Some(m) = w.get(..3).and_then(|m| "janfebmaraprmayjunjulaugsepoctnovdec".find(&m.to_ascii_lowercase())).filter(|i| i % 3 == 0) {
            month = month.or(Some(m as i64 / 3 + 1));
        }
    }
    Some(x509::days_from_civil(year?, month?, day?) * 86400 + time?)
}

// ---------------------------------------------------------------------------
// Loading

/// An answer.
#[derive(Clone, Debug)]
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Where it came from at last.
    pub url: Url,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1.as_str())
    }
}

/// A header, and the addresses that it is for when not for all.
#[derive(Clone, Debug)]
pub struct Header {
    pub name: String,
    pub value: String,
    pub scope: Option<Regex>,
}

impl Header {
    fn is_for(&self, url: &str) -> bool {
        self.scope.as_ref().is_none_or(|r| r.decide(url) == Some(true))
    }
}

/// Answers kept for as long as their servers allow (RFC 9111), to be used
/// by many loaders. Only those to requests that had nothing personal are.
pub struct Cache {
    /// The most bytes of all of them; one may have a quarter of that.
    most: usize,
    kept: Mutex<Kept>,
}

#[derive(Default)]
struct Kept {
    /// By address and the name that the loader went under.
    all: HashMap<(String, String), (Arc<Answer>, Instant, u64)>,
    bytes: usize,
    /// Counts the uses: those used longest ago go first.
    uses: u64,
}

impl Cache {
    pub fn new(most: usize) -> Cache {
        Cache { most, kept: Mutex::default() }
    }

    fn get(&self, key: &(String, String)) -> Option<Arc<Answer>> {
        let mut k = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        k.uses += 1;
        let now = k.uses;
        let (a, until, used) = k.all.get_mut(key)?;
        if *until > Instant::now() {
            *used = now;
            return Some(a.clone());
        }
        k.forget(key);
        None
    }

    fn put(&self, key: (String, String), a: &Answer) {
        let Some(time) = lasts(a, SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)) else { return };
        let size = weight(a);
        if size > self.most / 4 {
            return;
        }
        let mut k = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        k.forget(&key);
        while k.bytes + size > self.most {
            let Some(old) = k.all.iter().min_by_key(|(_, v)| v.2).map(|(o, _)| o.clone()) else { break };
            k.forget(&old);
        }
        k.uses += 1;
        k.bytes += size;
        let now = k.uses;
        k.all.insert(key, (Arc::new(a.clone()), Instant::now() + time, now));
    }
}

impl Kept {
    fn forget(&mut self, key: &(String, String)) {
        if let Some((a, ..)) = self.all.remove(key) {
            self.bytes -= weight(&a);
        }
    }
}

/// The bytes that an answer takes in a cache.
fn weight(a: &Answer) -> usize {
    a.body.len() + a.headers.iter().map(|h| h.0.len() + h.1.len() + 48).sum::<usize>() + 512
}

/// How long an answer that came at `now` may be used again; None: not at all.
fn lasts(a: &Answer, now: i64) -> Option<Duration> {
    const YEAR: i64 = 365 * 86400;
    if !matches!(a.status, 200 | 301 | 302 | 307 | 308) || a.header("Set-Cookie").is_some() || a.header("Vary").is_some_and(|v| v.contains('*')) {
        return None;
    }
    let rules: Vec<String> = a.headers.iter().filter(|h| h.0.eq_ignore_ascii_case("Cache-Control")).flat_map(|h| h.1.split(',')).map(|w| w.trim().to_ascii_lowercase()).collect();
    if rules.iter().any(|r| r == "no-store" || r.starts_with("no-cache")) {
        return None;
    }
    let date = |n: &str| a.header(n).and_then(http_date);
    let seconds = |v: &str| v.trim_matches('"').parse::<i64>().ok();
    let made = date("Date").unwrap_or(now);
    let fresh = if let Some(r) = rules.iter().find_map(|r| r.strip_prefix("max-age=")) {
        seconds(r)?
    } else if let Some(e) = a.header("Expires") {
        http_date(e)? - made
    } else if a.status == 200 && a.header("Pragma").is_none() {
        // A tenth of its age, as browsers have it.
        ((made - date("Last-Modified")?) / 10).min(86400)
    } else {
        return None;
    };
    let left = fresh.min(YEAR) - a.header("Age").and_then(seconds).unwrap_or(0).max(0);
    (left > 0).then(|| Duration::from_secs(left as u64))
}

/// Loads things. Several threads may use one at the same time.
pub struct Loader {
    pub rules: Rules,
    /// The name that it goes under.
    pub agent: String,
    /// Goes with all requests.
    pub headers: Vec<Header>,
    pub cookies: Mutex<Vec<Cookie>>,
    /// When everything has to be done.
    pub until: Instant,
    /// The most bytes of an answer.
    pub most: usize,
    /// Where [`Loader::part`] finds and keeps answers.
    pub cache: Option<Arc<Cache>>,
    idle: Mutex<Vec<Line>>,
}

/// The most bytes of the headers of an answer.
const HEAD: usize = 256 << 10;

/// Whether this can be the name of a header that a caller sets.
fn settable(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        && !["host", "content-length", "transfer-encoding", "connection", "te", "upgrade", "trailer"].contains(&name.to_ascii_lowercase().as_str())
}

impl Loader {
    pub fn new(rules: Rules, time: Duration) -> Loader {
        Loader {
            rules,
            agent: concat!("Mozilla/5.0 (compatible; MuCraft/", env!("CARGO_PKG_VERSION"), ")").into(),
            headers: Vec::new(),
            cookies: Mutex::new(Vec::new()),
            until: Instant::now() + time,
            most: 1 << 30,
            cache: None,
            idle: Mutex::new(Vec::new()),
        }
    }

    pub fn get(&self, url: &Url) -> Result<Answer, Trouble> {
        self.fetch("GET", url, &[], &[])
    }

    /// Loads something that a page names, or takes it from the cache.
    pub fn part(&self, url: &Url) -> Result<Answer, Trouble> {
        self.follow("GET", url, &[], &[], self.cache.as_deref())
    }

    /// Sends a request and follows where the answers point to.
    pub fn fetch(&self, method: &str, url: &Url, headers: &[(String, String)], body: &[u8]) -> Result<Answer, Trouble> {
        self.follow(method, url, headers, body, None)
    }

    /// The same, asking a cache before the servers.
    fn follow(&self, method: &str, url: &Url, headers: &[(String, String)], body: &[u8], cache: Option<&Cache>) -> Result<Answer, Trouble> {
        let (mut url, mut headers, mut method, mut body) = (url.clone(), headers.to_vec(), method, body);
        for _ in 0..=20 {
            let a = match cache {
                Some(c) => self.cached(c, &url)?,
                None => self.once(method, &url, &headers, body)?,
            };
            let Some(to) = a.header("Location").filter(|_| matches!(a.status, 301 | 302 | 303 | 307 | 308)) else { return Ok(a) };
            let next = url.join(to).ok_or_else(|| Trouble::Broken(format!("{url} points to '{to}'")))?;
            if a.status == 303 && method != "HEAD" {
                (method, body) = ("GET", &[]);
                headers.retain(|h| !h.0.eq_ignore_ascii_case("Content-Type"));
            }
            if next.origin() != url.origin() {
                // Others do not learn what was meant for this one.
                headers.retain(|h| !["authorization", "cookie", "proxy-authorization"].contains(&h.0.to_ascii_lowercase().as_str()));
            }
            url = next;
        }
        Err(Trouble::Broken(format!("{url} points on and on")))
    }

    /// The answer to a GET from the cache or its server; the rules for what
    /// may be reached hold for both.
    fn cached(&self, cache: &Cache, url: &Url) -> Result<Answer, Trouble> {
        let text = url.to_string();
        if url.user.is_some() || !self.cookies_for(url).is_empty() || self.headers.iter().any(|h| h.is_for(&text)) {
            return self.once("GET", url, &[], &[]);
        }
        self.rules.words(url)?;
        let key = (text, self.agent.clone());
        if let Some(a) = cache.get(&key).filter(|a| a.body.len() <= self.most) {
            return Ok(Answer::clone(&a));
        }
        let a = self.once("GET", url, &[], &[])?;
        cache.put(key, &a);
        Ok(a)
    }

    /// One request and its answer.
    fn once(&self, method: &str, url: &Url, headers: &[(String, String)], body: &[u8]) -> Result<Answer, Trouble> {
        let listed = self.rules.words(url)?;
        let origin = url.origin();
        loop {
            let kept = {
                let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
                idle.iter().rposition(|l| l.origin == origin && self.rules.takes(l.ip, listed)).map(|i| idle.remove(i))
            };
            let old = kept.is_some();
            let mut line = match kept {
                Some(l) => l,
                None => self.open(url)?,
            };
            match self.talk(&mut line, method, url, headers, body) {
                // It was closed while nobody used it.
                Err(Trouble::Dropped) if old => continue,
                Err(e) => return Err(e),
                Ok((mut a, keep)) => {
                    if keep {
                        self.idle.lock().unwrap_or_else(|e| e.into_inner()).push(line);
                    }
                    self.take_cookies(&a);
                    self.unpack(&mut a)?;
                    return Ok(a);
                }
            }
        }
    }

    fn open(&self, url: &Url) -> Result<Line, Trouble> {
        let mut last = Trouble::Late;
        for at in self.rules.check(url)? {
            let left = self.until.saturating_duration_since(Instant::now()).min(Duration::from_secs(10));
            if left.is_zero() {
                return Err(Trouble::Late);
            }
            match TcpStream::connect_timeout(&at, left) {
                Ok(sock) => {
                    sock.set_nodelay(true).ok();
                    let sock = Timed { sock, until: self.until };
                    let wire = if url.tls { Wire::Tls(Box::new(tls::connect(sock, &url.host, x509::anchors())?)) } else { Wire::Plain(sock) };
                    return Ok(Line { origin: url.origin(), ip: at.ip(), wire: BufReader::with_capacity(32 << 10, wire) });
                }
                Err(e) if e.kind() == ErrorKind::TimedOut => last = Trouble::Late,
                Err(e) if e.kind() == ErrorKind::ConnectionRefused => last = Trouble::Refused("the connection was refused".into()),
                Err(e) => last = Trouble::Refused(format!("no connection: {e}")),
            }
        }
        Err(last)
    }

    /// Sends the request and reads the answer; whether another one may
    /// follow on the same connection.
    fn talk(&self, line: &mut Line, method: &str, url: &Url, headers: &[(String, String)], body: &[u8]) -> Result<(Answer, bool), Trouble> {
        let text = url.to_string();
        let mut all: Vec<(&str, String)> = vec![("User-Agent", self.agent.clone()), ("Accept", "*/*".into()), ("Accept-Encoding", "gzip, deflate, br".into()), ("Accept-Language", "en-US,en;q=0.9".into())];
        let cookies = self.cookies_for(url);
        if !cookies.is_empty() {
            all.push(("Cookie", cookies));
        }
        if let Some(u) = &url.user {
            all.push(("Authorization", format!("Basic {}", crate::util::base64_encode(u.as_bytes()))));
        }
        let own = self.headers.iter().filter(|h| h.is_for(&text)).map(|h| (h.name.as_str(), h.value.clone()));
        for (k, v) in own.chain(headers.iter().map(|h| (h.0.as_str(), h.1.clone()))).filter(|h| settable(h.0)) {
            all.retain(|h| !h.0.eq_ignore_ascii_case(k));
            all.push((k, v));
        }
        let mut head = format!("{method} {} HTTP/1.1\r\nHost: {}\r\n", url.path, url.place());
        for (k, v) in all {
            // Nothing gets a line of its own through a value.
            head += &format!("{k}: {}\r\n", v.replace(|c: char| c < ' ' && c != '\t', " "));
        }
        if !body.is_empty() || !matches!(method, "GET" | "HEAD") {
            head += &format!("Content-Length: {}\r\n", body.len());
        }
        head += "\r\n";
        let wire = line.wire.get_mut();
        wire.socket().until = self.until;
        let mut all = head.into_bytes();
        if body.len() < 16 << 10 {
            all.extend_from_slice(body);
            wire.write_all(&all)?;
        } else {
            wire.write_all(&all)?;
            wire.write_all(body)?;
        }

        let r = &mut line.wire;
        let mut left = HEAD;
        let (status, new) = loop {
            let first = text_line(r, &mut left)?;
            let status = first.strip_prefix("HTTP/1.").and_then(|l| l.split(' ').nth(1)).and_then(|s| s.parse::<u16>().ok()).ok_or_else(|| Trouble::Broken(format!("{url} does not answer with HTTP")))?;
            if status >= 200 {
                break (status, first.starts_with("HTTP/1.1"));
            }
            while !text_line(r, &mut left)?.is_empty() {}
        };
        let mut a = Answer { status, headers: Vec::new(), body: Vec::new(), url: url.clone() };
        loop {
            let l = text_line(r, &mut left)?;
            if l.is_empty() {
                break;
            }
            if let Some((k, v)) = l.split_once(':') {
                a.headers.push((k.trim().into(), v.trim().into()));
            }
        }
        let has = |name: &str, word: &str| a.headers.iter().any(|h| h.0.eq_ignore_ascii_case(name) && h.1.split(',').any(|v| v.trim().eq_ignore_ascii_case(word)));
        let mut keep = if new { !has("Connection", "close") } else { has("Connection", "keep-alive") };
        let large = || Trouble::Broken(format!("{url} is larger than {} bytes", self.most));
        if method == "HEAD" || matches!(status, 204 | 304) {
        } else if has("Transfer-Encoding", "chunked") {
            loop {
                let l = text_line(r, &mut HEAD.clone())?;
                let n = usize::from_str_radix(l.split(';').next().unwrap_or("").trim(), 16).map_err(|_| Trouble::Broken(format!("a part of {url} has no length")))?;
                if n == 0 {
                    let mut left = HEAD;
                    while !text_line(r, &mut left)?.is_empty() {}
                    break;
                }
                if n > self.most - a.body.len() {
                    return Err(large());
                }
                if r.by_ref().take(n as u64).read_to_end(&mut a.body)? < n {
                    return Err(Trouble::Dropped);
                }
                text_line(r, &mut 8)?;
            }
        } else if let Some(n) = a.header("Content-Length") {
            let n = n.split(',').next().and_then(|v| v.trim().parse::<usize>().ok()).ok_or_else(|| Trouble::Broken(format!("{url} has a wrong length")))?;
            if n > self.most {
                return Err(large());
            }
            if r.by_ref().take(n as u64).read_to_end(&mut a.body)? < n {
                return Err(Trouble::Dropped);
            }
        } else {
            keep = false;
            r.by_ref().take(self.most as u64 + 1).read_to_end(&mut a.body)?;
            if a.body.len() > self.most {
                return Err(large());
            }
        }
        Ok((a, keep && r.buffer().is_empty()))
    }

    /// Undoes how the answer is packed for the way.
    fn unpack(&self, a: &mut Answer) -> Result<(), Trouble> {
        let kinds: Vec<String> = a.headers.iter().filter(|h| h.0.eq_ignore_ascii_case("Content-Encoding")).flat_map(|h| h.1.split(',').map(|v| v.trim().to_ascii_lowercase())).collect();
        for k in kinds.iter().rev() {
            if a.body.is_empty() {
                break;
            }
            let b = &a.body;
            let (out, bad) = match k.as_str() {
                "gzip" | "x-gzip" => match crate::filter::inflate::gzip_start(b) {
                    Some(at) => crate::filter::inflate::inflate_most(&b[at..], self.most),
                    // Some say so of what is not packed.
                    None => continue,
                },
                "deflate" => crate::filter::inflate::zlib_most(b, self.most),
                "br" => crate::filter::brotli::decode(b, 0),
                "identity" | "" => continue,
                k => return Err(Trouble::Broken(format!("{} is packed with {k}", a.url))),
            };
            if bad.is_some() && out.is_empty() || out.len() > self.most {
                return Err(Trouble::Broken(format!("{} cannot be unpacked", a.url)));
            }
            a.body = out;
        }
        a.headers.retain(|h| !h.0.eq_ignore_ascii_case("Content-Encoding"));
        Ok(())
    }

    fn cookies_for(&self, url: &Url) -> String {
        let all = self.cookies.lock().unwrap_or_else(|e| e.into_inner());
        let mut mine: Vec<&Cookie> = all.iter().filter(|c| c.is_for(url)).collect();
        // Those of longer paths come first.
        mine.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        mine.iter().map(|c| format!("{}={}", c.name, c.value)).collect::<Vec<_>>().join("; ")
    }

    fn take_cookies(&self, a: &Answer) {
        for h in a.headers.iter().filter(|h| h.0.eq_ignore_ascii_case("Set-Cookie")) {
            if let Some(c) = Cookie::read(&h.1, &a.url) {
                let mut all = self.cookies.lock().unwrap_or_else(|e| e.into_inner());
                all.retain(|o| (&o.name, &o.domain, &o.path) != (&c.name, &c.domain, &c.path));
                if all.len() < 1000 {
                    all.push(c);
                }
            }
        }
    }

    /// Loads several parts at once, `lines` at a time, and hands each answer out
    /// with its number.
    pub fn get_all(&self, urls: &[Url], lines: usize, take: &(dyn Fn(usize, Result<Answer, Trouble>) + Sync)) {
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..lines.min(urls.len()) {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(u) = urls.get(i) else { return };
                    take(i, self.part(u));
                });
            }
        });
    }
}

fn text_line(r: &mut impl BufRead, left: &mut usize) -> Result<String, Trouble> {
    let mut v = Vec::new();
    let n = r.by_ref().take(*left as u64).read_until(b'\n', &mut v)?;
    *left -= n;
    if v.pop() != Some(b'\n') {
        return Err(if *left == 0 { Trouble::Broken("the headers are too large".into()) } else { Trouble::Dropped });
    }
    if v.last() == Some(&b'\r') {
        v.pop();
    }
    Ok(String::from_utf8_lossy(&v).into_owned())
}

// ---------------------------------------------------------------------------
// For signatures

thread_local! {
    static RULES: std::cell::RefCell<Rules> = std::cell::RefCell::default();
}

/// Sets what [`get`] and [`post`] may reach on this thread.
pub fn set_rules(r: Rules) {
    RULES.with(|o| *o.borrow_mut() = r);
}

fn plain(method: &str, url: &str, headers: &[(String, String)], body: &[u8]) -> Result<Vec<u8>, String> {
    let at = Url::parse(url)?;
    let mut l = Loader::new(RULES.with(|r| r.borrow().clone()), Duration::from_secs(45));
    l.agent = "MuCraft".into();
    l.most = 64 << 20;
    let a = l.fetch(method, &at, headers, body).map_err(|e| format!("{url}: {e}"))?;
    if (200..300).contains(&a.status) { Ok(a.body) } else { Err(format!("{url}: HTTP {}", a.status)) }
}

pub fn get(url: &str) -> Result<Vec<u8>, String> {
    plain("GET", url, &[], &[])
}

pub fn post(url: &str, content_type: &str, body: &[u8]) -> Result<Vec<u8>, String> {
    plain("POST", url, &[("Content-Type".into(), content_type.into())], body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let p = |s: &str| Url::parse(s).map(|u| u.to_string()).unwrap_or_else(|_| "bad".into());
        for (from, to) in [
            ("http://tsa.example:8080/ts?x=1", "http://tsa.example:8080/ts?x=1"),
            (" HTTPS://Example.COM:443#top", "https://example.com/"),
            ("https:\\\\a.b\\c d\\..\\é?q='é #x", "https://a.b/%C3%A9?q=%27%C3%A9%20"),
            ("http://a/b/%2e%2E/../c/./d/..", "http://a/c/"),
            ("http://bücher.example/", "http://xn--bcher-kva.example/"),
            ("http://сайт。рф", "http://xn--80aswg.xn--p1ai/"),
            ("http://0x7f.1/", "http://127.0.0.1/"),
            ("http://2130706433:80/", "http://127.0.0.1/"),
            ("http://0177.0.0.01/", "http://127.0.0.1/"),
            ("http://[::1]:81/", "http://[::1]:81/"),
            ("http://[0:0::1]/x", "http://[::1]/x"),
            ("http://u:p%40@h/", "http://h/"),
            ("http://1.2.3.4.5/", "bad"),
            ("http://256.1.1.1/", "bad"),
            ("http:///", "bad"),
            ("http://a b/", "bad"),
            ("http://a:99999/", "bad"),
            ("ftp://x/", "bad"),
            ("/x", "bad"),
        ] {
            assert_eq!(p(from), to, "{from}");
        }
        assert_eq!(Url::parse("http://u:p%40@h/").unwrap().user.as_deref(), Some("u:p@"));
        let b = Url::parse("https://h:8/a/b?q").unwrap();
        for (href, to) in [("c", "https://h:8/a/c"), ("../c#x", "https://h:8/c"), ("/c?d", "https://h:8/c?d"), ("?z", "https://h:8/a/b?z"), ("#z", "https://h:8/a/b?q"), ("//o/x", "https://o/x"), ("http://o/", "http://o/"), ("https:c", "https://h:8/a/c"), ("a:b", ""), ("data:,x", ""), ("mailto:a@b", "")] {
            assert_eq!(b.join(href).map(|u| u.to_string()).unwrap_or_default(), to, "{href}");
        }
        let u = Url::parse("http://a.b.example/").unwrap();
        assert!(u.within("example") && u.within(".b.example") && u.within("a.b.example") && !u.within("c.example") && !u.within("xample") && !u.within(""));
    }

    #[test]
    fn who_is_public() {
        for a in ["8.8.8.8", "172.32.0.1", "2606:4700::1111", "::ffff:8.8.8.8", "64:ff9b::808:808"] {
            assert!(is_public(a.parse().unwrap()), "{a}");
        }
        for a in ["127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "224.0.0.1", "255.255.255.255", "::1", "::", "fe80::1", "fd00::1", "::ffff:127.0.0.1", "64:ff9b::7f00:1", "2002:7f00:1::", "ff02::1", "2001:db8::1", "::7f00:1"] {
            assert!(!is_public(a.parse().unwrap()), "{a}");
        }
    }

    #[test]
    fn rules() {
        let re = |s: &str| Regex::new(s, "").unwrap();
        let url = |s: &str| Url::parse(s).unwrap();
        let r = Rules { allow: vec![re(r"^http://127\.0\.0\.1(:|/|$)")], deny: vec![re("secret")], no_private: true, no_public: false };
        assert!(r.check(&url("http://127.1/a")).is_ok());
        for u in ["http://127.0.0.1/secret", "http://127.0.0.2/", "http://127.0.0.1.example/"] {
            assert!(matches!(r.check(&url(u)), Err(Trouble::Denied(_))), "{u}");
        }
        let r = Rules { no_private: true, ..Rules::default() };
        assert!(matches!(r.check(&url("http://[::1]/")), Err(Trouble::Denied(_))));
        assert!(r.check(&url("http://9.9.9.9/")).is_ok());
        // A rule that would never decide.
        let r = Rules { deny: vec![re("^(.+)+$x")], ..Rules::default() };
        assert!(r.check(&url(&format!("http://127.0.0.1/{}", "a".repeat(100)))).is_err());
    }

    #[test]
    fn cookies() {
        let u = Url::parse("https://www.shop.example/a/b?c").unwrap();
        let c = Cookie::read("id=1=2; Domain=.shop.example; Path=/a; Secure; HttpOnly", &u).unwrap();
        assert_eq!((c.name.as_str(), c.value.as_str(), c.domain.as_str(), c.only), ("id", "1=2", "shop.example", false));
        let is = |s: &str| c.is_for(&Url::parse(s).unwrap());
        assert!(is("https://shop.example/a") && is("https://x.shop.example/a/z") && !is("http://shop.example/a") && !is("https://shop.example/ab") && !is("https://noshop.example/a"));
        assert!(Cookie::read("a=1; Domain=other.example", &u).is_none() && Cookie::read("a=1; Domain=example", &u).is_none());
        let c = Cookie::read("a=1; Expires=Wed, 21 Oct 2015 07:28:00 GMT", &u).unwrap();
        assert_eq!((c.until, c.path.as_str(), c.is_for(&u)), (Some(1_445_412_480), "/a", false));
        assert!(Cookie::read("a=1; Expires=Wed, 21-Oct-15 07:28:00 GMT; Max-Age=60", &u).unwrap().is_for(&u));
    }

    /// A server that gives these answers, one after the other, on as many
    /// connections as come, and the requests that it got.
    fn server(answers: Vec<Vec<u8>>) -> (String, std::sync::mpsc::Receiver<String>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut answers = answers.into_iter().peekable();
            while answers.peek().is_some() {
                let mut c = BufReader::new(l.accept().unwrap().0);
                while answers.peek().is_some() {
                    let mut q = String::new();
                    while !q.ends_with("\r\n\r\n") {
                        if c.read_line(&mut q).unwrap_or(0) == 0 {
                            break;
                        }
                    }
                    if q.is_empty() {
                        break;
                    }
                    let n = q.lines().find_map(|l| l.strip_prefix("Content-Length: ")?.parse().ok()).unwrap_or(0);
                    let mut b = vec![0; n];
                    c.read_exact(&mut b).unwrap();
                    tell.send(q + &String::from_utf8_lossy(&b)).unwrap();
                    let a = answers.next().unwrap();
                    c.get_mut().write_all(&a).unwrap();
                    if a.windows(6).any(|w| w == b": clos") {
                        break;
                    }
                }
            }
        });
        (at, told)
    }

    #[test]
    fn loads() {
        let packed = |kind: &str, b: &[u8]| [format!("HTTP/1.1 200 OK\r\nContent-Encoding: {kind}\r\nContent-Length: {}\r\n\r\n", b.len()).as_bytes(), b].concat();
        let gz = b"\x1F\x8B\x08\x08\0\0\0\0\0\x03n\0\x4B\x4C\x06\0";
        let (at, told) = server(vec![
            b"HTTP/1.1 302 Found\r\nLocation: /two\r\nSet-Cookie: k=v\r\nContent-Length: 2\r\n\r\nno".to_vec(),
            b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3;x=y\r\nabc\r\n2\r\nde\r\n0\r\nT: x\r\n\r\n".to_vec(),
            packed("gzip", gz),
            packed("br", b"\x8f\x01\x80abcd\x03"),
            packed("deflate", &crate::filter::flate_encode(b"hello hello hello", 6)),
            b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nto the end".to_vec(),
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\ncut".to_vec(),
        ]);
        let mut l = Loader::new(Rules::default(), Duration::from_secs(5));
        let scope = |s: &str| Some(Regex::new(s, "").unwrap());
        l.headers = vec![Header { name: "X-A".into(), value: "1\r\nX-B: 2".into(), scope: None }, Header { name: "X-C".into(), value: "3".into(), scope: scope("two$") }, Header { name: "Host".into(), value: "x".into(), scope: None }];
        let url = |p: &str| Url::parse(&format!("{at}{p}")).unwrap();
        let a = l.fetch("POST", &url("/one?q"), &[("user-agent".into(), "me".into())], b"body").unwrap();
        assert_eq!((a.status, &a.body[..], a.url.path.as_str()), (200, &b"abcde"[..], "/two"));
        let q = told.recv().unwrap();
        assert!(q.starts_with("POST /one?q HTTP/1.1\r\nHost: 127.0.0.1:") && q.ends_with("\r\nContent-Length: 4\r\n\r\nbody") && q.contains("\r\nuser-agent: me\r\n") && !q.contains("User-Agent"), "{q}");
        assert!(q.contains("\r\nX-A: 1  X-B: 2\r\n") && !q.contains("X-C") && !q.contains("Cookie") && q.matches("Host").count() == 1);
        let q = told.recv().unwrap();
        assert!(q.contains("\r\nCookie: k=v\r\n") && q.contains("\r\nX-C: 3\r\n"), "{q}");
        assert_eq!(l.get(&url("/")).unwrap().body, b"ac");
        assert_eq!(l.get(&url("/")).unwrap().body, b"abcd");
        assert_eq!(l.get(&url("/")).unwrap().body, b"hello hello hello");
        assert_eq!(l.get(&url("/")).unwrap().body, b"to the end");
        assert_eq!(l.get(&url("/")).unwrap().status, 404);
        assert_eq!(l.get(&url("/")).unwrap_err(), Trouble::Dropped);
        assert!(get("http://127.0.0.1:1/").unwrap_err().contains("refused"));
        assert!(matches!(l.get(&Url::parse("http://nope.invalid/").unwrap()), Err(Trouble::NoHost(_))));
    }

    #[test]
    fn answers_are_used_again() {
        let ok = |h: &str, b: &str| format!("HTTP/1.1 200 OK\r\n{h}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{b}", b.len()).into_bytes();
        let (at, told) = server(vec![
            b"HTTP/1.1 301 Moved\r\nLocation: /b\r\nCache-Control: max-age=60\r\nContent-Length: 0\r\n\r\n".to_vec(),
            ok("Cache-Control: private, max-age=60", "one"),
            ok("Cache-Control: max-age=60", "two"),
            ok("Cache-Control: no-store", "three"),
            ok("Cache-Control: max-age=60", "four"),
            ok("Cache-Control: max-age=60", "five"),
            ok("Cache-Control: max-age=60", "six"),
        ]);
        let url = |p: &str| Url::parse(&format!("{at}{p}")).unwrap();
        let cache = Arc::new(Cache::new(1 << 20));
        let loader = || {
            let mut l = Loader::new(Rules::default(), Duration::from_secs(5));
            l.cache = Some(cache.clone());
            l
        };
        let l = loader();
        let body = |l: &Loader, p: &str| String::from_utf8(l.part(&url(p)).unwrap().body).unwrap();
        assert_eq!(body(&l, "/a"), "one");
        let a = loader().part(&url("/a")).unwrap();
        assert_eq!((&a.body[..], a.url.path.as_str()), (&b"one"[..], "/b"));
        // The page itself always comes from its server.
        assert_eq!(l.get(&url("/b")).unwrap().body, b"two");
        assert_eq!(body(&l, "/b"), "one");
        assert_eq!((body(&l, "/c"), body(&l, "/c")), ("three".into(), "four".into()));
        // Those with something personal neither take nor give.
        let mut own = loader();
        own.headers = vec![Header { name: "Authorization".into(), value: "x".into(), scope: None }];
        assert_eq!(body(&own, "/c"), "five");
        assert_eq!(body(&l, "/c"), "four");
        let mut own = loader();
        own.agent = "other".into();
        assert_eq!(body(&own, "/c"), "six");
        assert_eq!(told.try_iter().count(), 7);
        // What may not be reached is not there either.
        let mut shut = loader();
        shut.rules.deny = vec![Regex::new("/c$", "").unwrap()];
        assert!(matches!(shut.part(&url("/c")), Err(Trouble::Denied(_))));
    }

    #[test]
    fn how_long_answers_last() {
        let at = |status: u16, h: &[(&str, &str)]| {
            let a = Answer { status, headers: h.iter().map(|h| (h.0.into(), h.1.into())).collect(), body: Vec::new(), url: Url::parse("http://a/").unwrap() };
            lasts(&a, http_date("Wed, 21 Oct 2015 07:28:00 GMT").unwrap()).map(|d| d.as_secs())
        };
        let made = ("Date", "Wed, 21 Oct 2015 07:28:00 GMT");
        assert_eq!(at(200, &[]), None);
        assert_eq!(at(200, &[("Cache-Control", "public, Max-Age=90"), ("Age", "30")]), Some(60));
        assert_eq!(at(200, &[("Cache-Control", "max-age=90"), ("Age", "100")]), None);
        assert_eq!(at(200, &[("Cache-Control", "max-age=90, no-cache")]), None);
        assert_eq!(at(200, &[("Cache-Control", "max-age=90"), ("Vary", "*")]), None);
        assert_eq!(at(200, &[("Cache-Control", "max-age=90"), ("Set-Cookie", "a=b")]), None);
        assert_eq!(at(404, &[("Cache-Control", "max-age=90")]), None);
        assert_eq!(at(302, &[("Expires", "Wed, 21 Oct 2015 08:28:00 GMT"), made]), Some(3600));
        assert_eq!(at(200, &[("Expires", "0"), made]), None);
        assert_eq!(at(200, &[("Last-Modified", "Wed, 21 Oct 2015 07:18:00 GMT"), made]), Some(60));
        assert_eq!(at(200, &[("Last-Modified", "Wed, 21 Oct 2005 07:18:00 GMT"), made]), Some(86400));
        assert_eq!(at(302, &[("Last-Modified", "Wed, 21 Oct 2005 07:18:00 GMT"), made]), None);
    }

    #[test]
    fn caches_have_an_end() {
        let cache = Cache::new(10_000);
        let key = |n: usize| (n.to_string(), String::new());
        let put = |n: usize, size: usize| cache.put(key(n), &Answer { status: 200, headers: vec![("Cache-Control".into(), "max-age=9".into())], body: vec![0; size], url: Url::parse("http://a/").unwrap() });
        (0..4).for_each(|n| put(n, 1500));
        // One more pushes out what was used longest ago.
        assert!(cache.get(&key(0)).is_some());
        put(4, 1500);
        assert_eq!([0, 1, 2, 3, 4].map(|n| cache.get(&key(n)).is_some()), [true, false, true, true, true]);
        // One alone may not have much of it.
        put(9, 3000);
        assert!(cache.get(&key(9)).is_none());
        put(4, 10);
        let k = cache.kept.lock().unwrap();
        assert!(k.bytes <= 10_000 && k.bytes == k.all.values().map(|v| weight(&v.0)).sum::<usize>());
    }

    #[test]
    fn time_is_up() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/", l.local_addr().unwrap())).unwrap();
        assert_eq!(Loader::new(Rules::default(), Duration::from_millis(50)).get(&url).unwrap_err(), Trouble::Late);
    }
}
