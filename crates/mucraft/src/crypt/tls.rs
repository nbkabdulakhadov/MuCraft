//! A TLS 1.3 client (RFC 8446) over any stream: X25519 and P-256 key
//! agreement, AES-GCM and ChaCha20-Poly1305, and servers known by their
//! certificates. No resumption, early data or client certificates.

use super::aead::{fast_aes, same, Aead, TAG};
use super::bigint::BigUint;
use super::hash::{hkdf_expand, hkdf_extract, hmac, HashAlg};
use super::x509::{self, Certificate, PublicKey};
use super::{ec, rsa, x25519};
use std::io::{Error, ErrorKind, Read, Result, Write};

const X25519: u16 = 0x001d;
const P256: u16 = 0x0017;

const AES_128_GCM: u16 = 0x1301;
const AES_256_GCM: u16 = 0x1302;
const CHACHA20_POLY1305: u16 = 0x1303;

/// Kinds of records.
const CHANGE_CIPHER_SPEC: u8 = 20;
const ALERT: u8 = 21;
const HANDSHAKE: u8 = 22;
const DATA: u8 = 23;

/// The most plain text a record holds.
const MAX_PLAIN: usize = 1 << 14;
/// The longest handshake message taken.
const MAX_MESSAGE: usize = 1 << 18;

/// The random value that makes a ServerHello a HelloRetryRequest.
const RETRY: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91, 0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09,
    0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];

fn bad(what: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, format!("TLS: {}", what.into()))
}

fn cut() -> Error {
    bad("a message is cut short")
}

const OLD_SERVER: &str = "the server does not speak TLS 1.3, the only version supported";

fn alert_text(code: u8) -> String {
    let t = match code {
        10 => "unexpected message",
        20 => "bad record",
        40 => "no common settings",
        42..=46 => "bad certificate",
        47 => "illegal parameter",
        48 => "unknown certificate authority",
        49 => "access denied",
        50 | 51 => "decryption error",
        70 => return OLD_SERVER.into(),
        80 => "internal error of the server",
        112 => "unknown host name",
        116 => "the server wants a client certificate",
        120 => "no common protocol",
        _ => return format!("the server ended the connection (alert {code})"),
    };
    format!("the server ended the connection: {t}")
}

/// Reads the fields of a message.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or_else(cut)?;
        self.0 = b;
        Ok(a)
    }

    /// A number of `n` bytes.
    fn num(&mut self, n: usize) -> Result<usize> {
        Ok(self.take(n)?.iter().fold(0, |a, &b| a << 8 | b as usize))
    }

    /// Bytes after their length, which has `n` bytes.
    fn vec(&mut self, n: usize) -> Result<Fields<'a>> {
        let len = self.num(n)?;
        self.take(len).map(Fields)
    }
}

/// Appends what `f` writes, after its length in `n` bytes.
fn sized(out: &mut Vec<u8>, n: usize, f: impl FnOnce(&mut Vec<u8>)) {
    let at = out.len();
    out.resize(at + n, 0);
    f(out);
    let len = out.len() - at - n;
    out[at..at + n].copy_from_slice(&(len as u32).to_be_bytes()[4 - n..]);
}

fn put(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// What stays the same in both ClientHello messages of a connection.
struct Hello {
    host: String,
    random: [u8; 32],
    session: Vec<u8>,
}

impl Hello {
    fn message(&self, group: u16, share: &[u8], cookie: Option<&[u8]>) -> Vec<u8> {
        let mut m = vec![1];
        sized(&mut m, 3, |m| {
            put(m, 0x0303);
            m.extend_from_slice(&self.random);
            sized(m, 1, |m| m.extend_from_slice(&self.session));
            sized(m, 2, |m| {
                let gcm = [AES_128_GCM, AES_256_GCM];
                let all = if fast_aes() { [gcm[0], gcm[1], CHACHA20_POLY1305] } else { [CHACHA20_POLY1305, gcm[0], gcm[1]] };
                all.into_iter().for_each(|s| put(m, s));
            });
            sized(m, 1, |m| m.push(0));
            sized(m, 2, |m| {
                let mut ext = |kind: u16, f: &dyn Fn(&mut Vec<u8>)| {
                    put(m, kind);
                    sized(m, 2, |m| f(m));
                };
                let host = self.host.trim_end_matches('.');
                if host.parse::<std::net::IpAddr>().is_err() && !host.starts_with('[') {
                    ext(0, &|m| {
                        sized(m, 2, |m| {
                            m.push(0);
                            sized(m, 2, |m| m.extend_from_slice(host.as_bytes()));
                        })
                    });
                }
                ext(10, &|m| {
                    sized(m, 2, |m| {
                        put(m, X25519);
                        put(m, P256);
                    })
                });
                // The last three only for the signatures of certificates.
                ext(13, &|m| {
                    sized(m, 2, |m| {
                        let algs = [0x0403, 0x0804, 0x0503, 0x0805, 0x0806, 0x0603, 0x0807, 0x0809, 0x080a, 0x080b, 0x0401, 0x0501, 0x0601];
                        algs.into_iter().for_each(|a| put(m, a));
                    })
                });
                ext(16, &|m| sized(m, 2, |m| sized(m, 1, |m| m.extend_from_slice(b"http/1.1"))));
                ext(43, &|m| sized(m, 1, |m| put(m, 0x0304)));
                if let Some(c) = cookie {
                    ext(44, &|m| sized(m, 2, |m| m.extend_from_slice(c)));
                }
                ext(51, &|m| {
                    sized(m, 2, |m| {
                        put(m, group);
                        sized(m, 2, |m| m.extend_from_slice(share));
                    })
                });
            });
        });
        m
    }
}

/// The fields of a ServerHello that matter.
struct ServerHello<'a> {
    retry: bool,
    suite: u16,
    /// The group and, but for a retry, the server's share.
    share: Option<(u16, &'a [u8])>,
    cookie: Option<&'a [u8]>,
}

impl<'a> ServerHello<'a> {
    fn parse(m: &'a [u8], session: &[u8]) -> Result<ServerHello<'a>> {
        let mut f = Fields(&m[4..]);
        f.num(2)?;
        let retry = f.take(32)? == RETRY;
        let echoed = f.vec(1)?.0;
        let suite = f.num(2)? as u16;
        f.num(1)?;
        let mut h = ServerHello { retry, suite, share: None, cookie: None };
        let mut version = 0;
        if !f.0.is_empty() {
            let mut list = f.vec(2)?;
            while !list.0.is_empty() {
                let kind = list.num(2)?;
                let mut e = list.vec(2)?;
                match kind {
                    43 => version = e.num(2)?,
                    44 => h.cookie = Some(e.vec(2)?.0),
                    51 => {
                        let group = e.num(2)? as u16;
                        h.share = Some((group, if retry { &[] } else { e.vec(2)?.0 }));
                    }
                    _ => {}
                }
            }
        }
        if version != 0x0304 {
            return Err(bad(OLD_SERVER));
        }
        if echoed != session {
            return Err(bad("the server answers another session"));
        }
        Ok(h)
    }
}

/// HKDF-Expand-Label.
fn expand(alg: HashAlg, key: &[u8], label: &str, context: &[u8], len: usize) -> Vec<u8> {
    let mut info = Vec::new();
    put(&mut info, len as u16);
    sized(&mut info, 1, |i| {
        i.extend_from_slice(b"tls13 ");
        i.extend_from_slice(label.as_bytes());
    });
    sized(&mut info, 1, |i| i.extend_from_slice(context));
    hkdf_expand(alg, key, &info, len)
}

/// One direction of an encrypted connection.
struct Keys {
    suite: u16,
    traffic: Vec<u8>,
    aead: Aead,
    iv: [u8; 12],
    /// How many records these keys have covered.
    count: u64,
}

fn suite_hash(suite: u16) -> HashAlg {
    if suite == AES_256_GCM {
        HashAlg::Sha384
    } else {
        HashAlg::Sha256
    }
}

impl Keys {
    fn new(suite: u16, traffic: Vec<u8>) -> Keys {
        let alg = suite_hash(suite);
        let key = expand(alg, &traffic, "key", &[], if suite == AES_128_GCM { 16 } else { 32 });
        let aead = if suite == CHACHA20_POLY1305 { Aead::chacha20_poly1305(&key) } else { Aead::aes_gcm(&key) };
        let iv = expand(alg, &traffic, "iv", &[], 12).try_into().unwrap();
        Keys { suite, aead: aead.expect("a key of the right size"), iv, count: 0, traffic }
    }

    fn update(&mut self) {
        let alg = suite_hash(self.suite);
        *self = Keys::new(self.suite, expand(alg, &self.traffic, "traffic upd", &[], alg.output_len()));
    }

    fn nonce(&mut self) -> [u8; 12] {
        let mut n = self.iv;
        n[4..].iter_mut().zip(self.count.to_be_bytes()).for_each(|(n, c)| *n ^= c);
        self.count += 1;
        n
    }
}

/// An encrypted connection to a server whose certificate has been checked.
pub struct TlsStream<S: Read + Write> {
    sock: S,
    /// Bytes from the server and how many of them are used.
    raw: Vec<u8>,
    used: usize,
    read: Option<Keys>,
    write: Option<Keys>,
    /// Data for the reader and how much of it is taken.
    plain: Vec<u8>,
    taken: usize,
    /// Handshake messages, the last of which may be cut.
    messages: Vec<u8>,
    ended: bool,
}

/// Opens a connection to `host` over `sock` and checks the server's
/// certificate against `anchors`.
pub fn connect<S: Read + Write>(sock: S, host: &str, anchors: &[Certificate]) -> Result<TlsStream<S>> {
    if anchors.is_empty() {
        return Err(bad("no certificate authorities found; SSL_CERT_FILE can name a file with them"));
    }
    let random = |_| super::random_bytes(32).try_into().unwrap();
    let [random, session, private]: [[u8; 32]; 3] = [0, 1, 2].map(random);
    let hello = Hello { host: host.to_string(), random, session: session.to_vec() };
    let first = hello.message(X25519, &x25519::public_key(&private), None);
    let check = |chain: &[Certificate]| x509::check_server(chain, host, anchors, x509::now());
    let mut s = TlsStream { sock, raw: Vec::new(), used: 0, read: None, write: None, plain: Vec::new(), taken: 0, messages: Vec::new(), ended: false };
    match s.handshake(&hello, first, private, &check) {
        Ok(()) => Ok(s),
        Err(e) => {
            if e.kind() == ErrorKind::InvalidData {
                // Any fatal alert tells the server that this is over.
                s.send(ALERT, &[2, 40]).ok();
            }
            Err(e)
        }
    }
}

impl<S: Read + Write> TlsStream<S> {
    fn handshake(&mut self, hello: &Hello, first: Vec<u8>, private: [u8; 32], check: &dyn Fn(&[Certificate]) -> std::result::Result<(), String>) -> Result<()> {
        self.send(HANDSHAKE, &first)?;
        let mut log = first;
        let mut answer = self.message()?;
        if answer[0] != 2 {
            return Err(bad("the server did not answer the greeting"));
        }
        let mut ecdh = None;
        let mut sh = ServerHello::parse(&answer, &hello.session)?;
        let suite = sh.suite;
        if ![AES_128_GCM, AES_256_GCM, CHACHA20_POLY1305].contains(&suite) {
            return Err(bad("the server chose an unknown cipher"));
        }
        let alg = suite_hash(suite);
        if sh.retry {
            let group = sh.share.map_or(X25519, |s| s.0);
            let share = match group {
                P256 => {
                    let k = loop {
                        let k = BigUint::from_be(&super::random_bytes(32));
                        if !k.is_zero() && k < ec::p256().n {
                            break k;
                        }
                    };
                    let (x, y) = ec::p256().public_key(&k).ok_or_else(|| bad("no key"))?;
                    ecdh = Some(k);
                    ec::p256().encode_point(&x, &y)
                }
                // Only the cookie was missing.
                X25519 if sh.share.is_none() && sh.cookie.is_some() => x25519::public_key(&private).to_vec(),
                _ => return Err(bad("the server asks for an unknown key agreement")),
            };
            let second = hello.message(group, &share, sh.cookie);
            let digest = alg.digest(&[&log]);
            log = vec![254, 0, 0, digest.len() as u8];
            log.extend_from_slice(&digest);
            log.extend_from_slice(&answer);
            log.extend_from_slice(&second);
            self.send(HANDSHAKE, &second)?;
            answer = self.message()?;
            if answer[0] != 2 {
                return Err(bad("the server did not answer the greeting"));
            }
            sh = ServerHello::parse(&answer, &hello.session)?;
            if sh.retry || sh.suite != suite {
                return Err(bad("the server changed its mind twice"));
            }
        }
        let shared = match (sh.share, ecdh) {
            (Some((X25519, s)), None) => {
                let s: &[u8; 32] = s.try_into().map_err(|_| bad("bad key share"))?;
                let z = x25519::x25519(&private, s).to_vec();
                if same(&z, &[0; 32]) {
                    return Err(bad("bad key share"));
                }
                z
            }
            (Some((P256, s)), Some(k)) if s.first() == Some(&4) => {
                let q = ec::p256().decode_point(s).ok_or_else(|| bad("bad key share"))?;
                ec::p256().mul_ct(&k, &q).ok_or_else(|| bad("bad key share"))?.0.to_be(32)
            }
            _ => return Err(bad("the server chose another key agreement")),
        };
        log.extend_from_slice(&answer);
        self.no_rest()?;

        let zero = vec![0u8; alg.output_len()];
        let empty = alg.digest(&[]);
        let derive = |from: &[u8], label: &str, log: &[u8]| expand(alg, from, label, &alg.digest(&[log]), alg.output_len());
        let early = hkdf_extract(alg, &zero, &zero);
        let hs = hkdf_extract(alg, &expand(alg, &early, "derived", &empty, zero.len()), &shared);
        let client = derive(&hs, "c hs traffic", &log);
        let server = derive(&hs, "s hs traffic", &log);
        let master = hkdf_extract(alg, &expand(alg, &hs, "derived", &empty, zero.len()), &zero);
        self.read = Some(Keys::new(suite, server.clone()));
        // Some boxes on the way expect to see this record.
        self.send(CHANGE_CIPHER_SPEC, &[1])?;
        self.write = Some(Keys::new(suite, client.clone()));

        let mut m = self.message()?;
        if m[0] != 8 {
            return Err(bad("the server's extensions are missing"));
        }
        log.extend_from_slice(&m);
        m = self.message()?;
        let mut wanted = None;
        if m[0] == 13 {
            wanted = Some(Fields(&m[4..]).vec(1)?.0.to_vec());
            log.extend_from_slice(&m);
            m = self.message()?;
        }
        if m[0] != 11 {
            return Err(bad("the server's certificate is missing"));
        }
        let mut f = Fields(&m[4..]);
        f.vec(1)?;
        let mut list = f.vec(3)?;
        let mut chain = Vec::new();
        while !list.0.is_empty() && chain.len() < 16 {
            let der = list.vec(3)?.0;
            chain.push(Certificate::parse(der).ok_or_else(|| bad("the server's certificate cannot be read"))?);
            list.vec(2)?;
        }
        log.extend_from_slice(&m);
        let leaf = chain.first().ok_or_else(|| bad("the server sent no certificate"))?;

        m = self.message()?;
        if m[0] != 15 {
            return Err(bad("the server's signature is missing"));
        }
        let mut f = Fields(&m[4..]);
        let kind = f.num(2)? as u16;
        let mut signed = vec![b' '; 64];
        signed.extend_from_slice(b"TLS 1.3, server CertificateVerify\0");
        signed.extend_from_slice(&alg.digest(&[&log]));
        if !verify(&leaf.key, kind, &signed, f.vec(2)?.0) {
            return Err(bad("the server's signature is wrong"));
        }
        check(&chain).map_err(bad)?;
        log.extend_from_slice(&m);

        m = self.message()?;
        let finished = |traffic: &[u8], log: &[u8]| hmac(alg, &expand(alg, traffic, "finished", &[], zero.len()), &[&alg.digest(&[log])]);
        if m[0] != 20 || !same(&m[4..], &finished(&server, &log)) {
            return Err(bad("the handshake was changed on its way"));
        }
        log.extend_from_slice(&m);
        self.no_rest()?;
        let (client_data, server_data) = (derive(&master, "c ap traffic", &log), derive(&master, "s ap traffic", &log));

        if let Some(context) = wanted {
            let mut none = vec![11];
            sized(&mut none, 3, |n| {
                sized(n, 1, |n| n.extend_from_slice(&context));
                sized(n, 3, |_| {});
            });
            self.send(HANDSHAKE, &none)?;
            log.extend_from_slice(&none);
        }
        let mut last = vec![20];
        sized(&mut last, 3, |l| l.extend_from_slice(&finished(&client, &log)));
        self.send(HANDSHAKE, &last)?;
        self.read = Some(Keys::new(suite, server_data));
        self.write = Some(Keys::new(suite, client_data));
        Ok(())
    }

    /// Nothing may follow in the record before the keys change.
    fn no_rest(&self) -> Result<()> {
        if self.messages.is_empty() {
            Ok(())
        } else {
            Err(bad("unexpected message"))
        }
    }

    /// Reads until `n` unused bytes are there; false at the end of the stream.
    fn fill(&mut self, n: usize) -> Result<bool> {
        if self.used > 0 && self.raw.len() < self.used + n {
            self.raw.drain(..self.used);
            self.used = 0;
        }
        while self.raw.len() < self.used + n {
            let at = self.raw.len();
            self.raw.resize(at + (32 << 10), 0);
            let got = self.sock.read(&mut self.raw[at..]);
            self.raw.truncate(at + *got.as_ref().unwrap_or(&0));
            match got {
                Ok(0) => return Ok(false),
                Err(e) if e.kind() != ErrorKind::Interrupted => return Err(e),
                _ => {}
            }
        }
        Ok(true)
    }

    /// The next record: its kind and what is in it. `None` at the end of the
    /// connection.
    fn record(&mut self) -> Result<Option<(u8, Vec<u8>)>> {
        loop {
            let ended = || Error::new(ErrorKind::UnexpectedEof, "TLS: the server closed the connection too early");
            if !self.fill(5)? {
                return Err(ended());
            }
            let head: [u8; 5] = self.raw[self.used..self.used + 5].try_into().unwrap();
            let len = u16::from_be_bytes([head[3], head[4]]) as usize;
            if head[1] != 3 {
                return Err(bad("the answer is not TLS"));
            }
            if len > MAX_PLAIN + 256 {
                return Err(bad("a record is too long"));
            }
            if !self.fill(5 + len)? {
                return Err(ended());
            }
            let mut body = self.raw[self.used + 5..self.used + 5 + len].to_vec();
            self.used += 5 + len;
            let mut kind = head[0];
            if kind == CHANGE_CIPHER_SPEC && body == [1] {
                continue;
            }
            if let Some(keys) = &mut self.read {
                if kind != DATA {
                    return Err(bad("a record is not encrypted"));
                }
                let nonce = keys.nonce();
                let n = keys.aead.open(&nonce, &head, &mut body).ok_or_else(|| bad("a record was changed on its way"))?;
                // The kind stands after the text, before any padding.
                let end = body[..n].iter().rposition(|b| *b != 0).ok_or_else(|| bad("an empty record"))?;
                kind = body[end];
                body.truncate(end);
            }
            if body.len() > MAX_PLAIN {
                return Err(bad("a record is too long"));
            }
            if kind == ALERT {
                let [_, code] = body[..] else { return Err(cut()) };
                if code == 0 {
                    self.ended = true;
                    return Ok(None);
                }
                return Err(bad(alert_text(code)));
            }
            return Ok(Some((kind, body)));
        }
    }

    /// Takes a whole handshake message off the ones read.
    fn whole_message(&mut self) -> Result<Option<Vec<u8>>> {
        let Some(head) = self.messages.get(1..4) else { return Ok(None) };
        let n = 4 + Fields(head).num(3)?;
        if n > MAX_MESSAGE {
            return Err(bad("a message is too long"));
        }
        Ok((self.messages.len() >= n).then(|| self.messages.drain(..n).collect()))
    }

    /// The next handshake message, with its head.
    fn message(&mut self) -> Result<Vec<u8>> {
        loop {
            if let Some(m) = self.whole_message()? {
                return Ok(m);
            }
            match self.record()? {
                Some((HANDSHAKE, b)) if !b.is_empty() => self.messages.extend_from_slice(&b),
                Some(_) => return Err(bad("unexpected message")),
                None => return Err(bad("the server ended the connection")),
            }
        }
    }

    /// Sends one kind of content in as many records as it needs.
    fn send(&mut self, kind: u8, data: &[u8]) -> Result<()> {
        let mut out = Vec::with_capacity(data.len() + data.len() / MAX_PLAIN * 32 + 64);
        for c in data.chunks(MAX_PLAIN) {
            let start = out.len() + 5;
            match &mut self.write {
                Some(keys) => {
                    let len = (c.len() + 1 + TAG) as u16;
                    let head = [DATA, 3, 3, (len >> 8) as u8, len as u8];
                    out.extend_from_slice(&head);
                    out.extend_from_slice(c);
                    out.push(kind);
                    let nonce = keys.nonce();
                    keys.aead.seal(&nonce, &head, &mut out, start);
                }
                None => {
                    out.extend_from_slice(&[kind, 3, if kind == HANDSHAKE { 1 } else { 3 }]);
                    put(&mut out, c.len() as u16);
                    out.extend_from_slice(c);
                }
            }
        }
        self.sock.write_all(&out)?;
        self.sock.flush()
    }

    /// Messages after the handshake: tickets are left alone, keys change.
    fn later_messages(&mut self) -> Result<()> {
        while let Some(m) = self.whole_message()? {
            match (m[0], &m[4..]) {
                (4, _) => {}
                (24, [ask @ 0..=1]) => {
                    self.read.as_mut().unwrap().update();
                    if *ask == 1 {
                        self.send(HANDSHAKE, &[24, 0, 0, 1, 0])?;
                        self.write.as_mut().unwrap().update();
                    }
                }
                _ => return Err(bad("unexpected message")),
            }
        }
        Ok(())
    }

    pub fn get_mut(&mut self) -> &mut S {
        &mut self.sock
    }
}

impl<S: Read + Write> Read for TlsStream<S> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        while self.taken == self.plain.len() && !self.ended && !buf.is_empty() {
            match self.record()? {
                Some((DATA, b)) if self.messages.is_empty() => (self.plain, self.taken) = (b, 0),
                Some((HANDSHAKE, b)) if !b.is_empty() => {
                    self.messages.extend_from_slice(&b);
                    self.later_messages()?;
                }
                Some(_) => return Err(bad("unexpected message")),
                None => {}
            }
        }
        let n = buf.len().min(self.plain.len() - self.taken);
        buf[..n].copy_from_slice(&self.plain[self.taken..self.taken + n]);
        self.taken += n;
        Ok(n)
    }
}

impl<S: Read + Write> Write for TlsStream<S> {
    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        self.send(DATA, buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> Result<()> {
        self.sock.flush()
    }
}

impl<S: Read + Write> Drop for TlsStream<S> {
    /// Tells the server that nothing more comes.
    fn drop(&mut self) {
        if self.write.is_some() {
            self.send(ALERT, &[1, 0]).ok();
        }
    }
}

/// Checks a signature by the number TLS gives its kind.
fn verify(key: &PublicKey, kind: u16, data: &[u8], sig: &[u8]) -> bool {
    let alg = |oid: &str| key.verify(oid, &[], None, data, sig).unwrap_or(false);
    let curve = match key {
        PublicKey::Ec { curve, .. } => curve.size,
        _ => 0,
    };
    let pss = |h: HashAlg| match key {
        PublicKey::Rsa { n, e } => rsa::verify_pss(n, e, sig, &h.digest(&[data]), h, h, Some(h.output_len())),
        _ => false,
    };
    match kind {
        0x0403 => curve == 32 && alg("1.2.840.10045.4.3.2"),
        0x0503 => curve == 48 && alg("1.2.840.10045.4.3.3"),
        0x0603 => curve == 66 && alg("1.2.840.10045.4.3.4"),
        0x0804 | 0x0809 => pss(HashAlg::Sha256),
        0x0805 | 0x080a => pss(HashAlg::Sha384),
        0x0806 | 0x080b => pss(HashAlg::Sha512),
        0x0807 => alg("1.3.101.112"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypt::aead::tests::hex;

    /// Gives what a server once sent and keeps what the client sends.
    struct Replay {
        input: std::io::Cursor<Vec<u8>>,
        output: std::rc::Rc<std::cell::RefCell<Vec<u8>>>,
    }

    impl Read for Replay {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for Replay {
        fn write(&mut self, buf: &[u8]) -> Result<usize> {
            self.output.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    /// The simple handshake of RFC 8448, section 3, from the client's side.
    #[test]
    fn rfc8448() {
        let mut lines = include_str!("tls_rfc8448.txt").lines().filter(|l| !l.starts_with('#')).map(hex);
        let mut next = || lines.next().unwrap();
        let (private, hello, server) = (next(), next(), next());
        let (client_last, client_data, server_data, client_alert) = (next(), next(), next(), next());
        let output = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let input = std::io::Cursor::new([server, server_data].concat());
        let sock = Replay { input, output: output.clone() };
        let mut s = TlsStream { sock, raw: Vec::new(), used: 0, read: None, write: None, plain: Vec::new(), taken: 0, messages: Vec::new(), ended: false };
        let check = |chain: &[Certificate]| if chain.len() == 1 && chain[0].subject.contains("rsa") { Ok(()) } else { Err("chain".into()) };
        let h = Hello { host: "server".into(), random: [0; 32], session: Vec::new() };
        s.handshake(&h, hello.clone(), private.try_into().unwrap(), &check).unwrap();
        let sent = std::mem::take(&mut *output.borrow_mut());
        let ccs = [20, 3, 3, 0, 1, 1];
        assert_eq!(sent[5..], [&hello[..], &ccs, &client_last].concat());
        let data: Vec<u8> = (0..50).collect();
        s.write_all(&data).unwrap();
        assert_eq!(*output.borrow(), client_data);
        let mut got = Vec::new();
        s.read_to_end(&mut got).unwrap();
        assert_eq!(got, data);
        output.borrow_mut().clear();
        drop(s);
        assert_eq!(*output.borrow(), client_alert);
    }

    #[test]
    fn labels() {
        let key = hex("33ad0a1c607ec03b09e6cd9893680ce210adf300aa1f2660e1b22e10f170f92a");
        let d = expand(HashAlg::Sha256, &key, "derived", &HashAlg::Sha256.digest(&[]), 32);
        assert_eq!(d, hex("6f2615a108c702c5678f54fc9dbab69716c076189c48250cebeac3576c3611ba"));
    }
}
