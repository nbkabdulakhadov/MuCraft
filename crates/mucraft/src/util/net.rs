//! A minimal HTTP/1.1 client over `std::net` for the services signatures use
//! (RFC 3161 time-stamp authorities, OCSP responders, CRL distribution
//! points): http and https, GET and POST, Content-Length and chunked bodies,
//! redirects and timeouts.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub struct Response {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Whether the URL is https, its host, port and path.
fn split_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let (tls, rest) = match (url.strip_prefix("http://"), url.strip_prefix("https://")) {
        (Some(r), _) => (false, r),
        (_, Some(r)) => (true, r),
        _ => return Err(format!("{url}: not an http URL")),
    };
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.contains(']') || h.ends_with(']') => (h.to_string(), p.parse().map_err(|_| format!("bad port in {url}"))?),
        _ => (hostport.to_string(), default_port(tls)),
    };
    Ok((tls, host, port, path.to_string()))
}

fn default_port(tls: bool) -> u16 {
    if tls {
        443
    } else {
        80
    }
}

/// Whether an answer with a Content-Length is all there.
fn whole(raw: &[u8]) -> bool {
    let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else { return false };
    let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
    let length = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok());
    length.is_some_and(|n| raw.len() - end - 4 >= n)
}

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

fn request_once(method: &str, url: &str, content_type: Option<&str>, body: &[u8]) -> Result<(Response, Option<String>), String> {
    let (tls, host, port, path) = split_url(url)?;
    let addr = (host.trim_matches(|c| c == '[' || c == ']'), port).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.next().ok_or(format!("{host}: no address"))?;
    let s = TcpStream::connect_timeout(&addr, Duration::from_secs(15)).map_err(|e| format!("{url}: {e}"))?;
    s.set_read_timeout(Some(Duration::from_secs(30))).ok();
    s.set_write_timeout(Some(Duration::from_secs(30))).ok();
    let mut s: Box<dyn Stream> = if tls {
        Box::new(crate::crypt::tls::connect(s, &host, crate::crypt::x509::anchors()).map_err(|e| format!("{url}: {e}"))?)
    } else {
        Box::new(s)
    };
    let host_hdr = if port == default_port(tls) { host.clone() } else { format!("{host}:{port}") };
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: MuCraft\r\nAccept: */*\r\nConnection: close\r\n");
    if let Some(ct) = content_type {
        req.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    if method == "POST" {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).and_then(|_| s.write_all(body)).map_err(|e| format!("{url}: {e}"))?;
    let mut raw = Vec::new();
    let mut buf = [0u8; 16384];
    loop {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if whole(&raw) {
                    break;
                }
                if raw.len() > 64 << 20 {
                    return Err(format!("{url}: response too large"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            // A reset after the response arrived still leaves a usable reply.
            Err(e) if !raw.is_empty() && e.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(e) => return Err(format!("{url}: {e}")),
        }
    }
    let hdr_end = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or(format!("{url}: malformed HTTP response"))?;
    let head = String::from_utf8_lossy(&raw[..hdr_end]).into_owned();
    let mut lines = head.split("\r\n");
    let status: u16 = lines.next().and_then(|l| l.split_whitespace().nth(1)).and_then(|c| c.parse().ok()).ok_or(format!("{url}: bad status line"))?;
    let mut content_type = String::new();
    let mut location = None;
    let mut chunked = false;
    let mut length = None;
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
        match k.as_str() {
            "content-type" => content_type = v.to_string(),
            "location" => location = Some(v.to_string()),
            "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
            "content-length" => length = v.parse::<usize>().ok(),
            _ => {}
        }
    }
    let mut body = raw[hdr_end + 4..].to_vec();
    if chunked {
        let mut out = Vec::new();
        let mut p = 0;
        loop {
            let Some(eol) = body[p..].windows(2).position(|w| w == b"\r\n") else { break };
            let size = usize::from_str_radix(String::from_utf8_lossy(&body[p..p + eol]).split(';').next().unwrap_or("").trim(), 16).unwrap_or(0);
            p += eol + 2;
            if size == 0 || p + size > body.len() {
                break;
            }
            out.extend_from_slice(&body[p..p + size]);
            p += size + 2;
        }
        body = out;
    } else if let Some(n) = length {
        body.truncate(n);
    }
    Ok((Response { status, content_type, body }, location))
}

/// Sends a request, following up to five redirects.
pub fn request(method: &str, url: &str, content_type: Option<&str>, body: &[u8]) -> Result<Response, String> {
    let mut url = url.to_string();
    for _ in 0..5 {
        let (r, loc) = request_once(method, &url, content_type, body)?;
        match (r.status, loc) {
            (301 | 302 | 303 | 307 | 308, Some(l)) => {
                url = if l.starts_with("http") {
                    l
                } else {
                    let (tls, h, p, _) = split_url(&url)?;
                    format!("{}://{h}:{p}{l}", if tls { "https" } else { "http" })
                };
            }
            (200..=299, _) => return Ok(r),
            (s, _) => return Err(format!("{url}: HTTP {s}")),
        }
    }
    Err(format!("{url}: too many redirects"))
}

pub fn get(url: &str) -> Result<Vec<u8>, String> {
    request("GET", url, None, &[]).map(|r| r.body)
}

pub fn post(url: &str, content_type: &str, body: &[u8]) -> Result<Vec<u8>, String> {
    request("POST", url, Some(content_type), body).map(|r| r.body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(split_url("http://tsa.example:8080/ts?x=1").unwrap(), (false, "tsa.example".into(), 8080, "/ts?x=1".into()));
        assert_eq!(split_url("http://ocsp.example").unwrap(), (false, "ocsp.example".into(), 80, "/".into()));
        assert_eq!(split_url("https://x/").unwrap(), (true, "x".into(), 443, "/".into()));
        assert!(split_url("ftp://x/").is_err());
    }

    #[test]
    fn local_round_trip() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            while !got.ends_with(b"hi") {
                let n = c.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
            }
            assert!(String::from_utf8_lossy(&got).starts_with("POST /q HTTP/1.1"));
            c.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n").unwrap();
        });
        let r = request("POST", &format!("http://127.0.0.1:{port}/q"), Some("application/x"), b"hi").unwrap();
        t.join().unwrap();
        assert_eq!(r.body, b"abcde");
        assert_eq!(r.content_type, "application/x");
    }
}
