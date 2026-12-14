//! RFC 3161 time stamps: requesting a token from a time-stamp authority
//! over HTTP and verifying tokens (the TSA's CMS signature over TSTInfo and
//! the message imprint).

use super::asn1::{children, int_bytes, octets, oid, oid_der, read, seq, tlv, alg_id};
use super::cms::{self, Content, Status};
use super::hash::HashAlg;
use super::x509::{self, Certificate};

#[derive(Debug, Clone)]
pub struct TstInfo {
    pub policy: String,
    pub hash: Option<HashAlg>,
    pub imprint: Vec<u8>,
    pub serial: Vec<u8>,
    pub time: i64,
    pub nonce: Option<Vec<u8>>,
}

pub fn parse_tstinfo(der: &[u8]) -> Option<TstInfo> {
    let (s, _) = read(der)?;
    let f = children(s.value);
    let mi = children(f.get(2)?.value);
    let alg = children(mi.first()?.value).first().map(|o| oid(o.value)).unwrap_or_default();
    let time = x509::parse_time(f.get(4)?)?;
    let nonce = f.iter().skip(5).find(|t| t.tag == 0x02).map(|t| t.value.to_vec());
    Some(TstInfo { policy: oid(f.get(1)?.value), hash: HashAlg::from_oid(&alg), imprint: mi.get(1)?.value.to_vec(), serial: f.get(3)?.value.to_vec(), time, nonce })
}

#[derive(Debug, Clone)]
pub struct TimeStamp {
    pub status: Status,
    pub time: Option<i64>,
    /// The TSA's certificate subject.
    pub tsa: String,
    pub signer: Option<Certificate>,
    pub certs: Vec<Certificate>,
}

/// Verifies a time-stamp token (a ContentInfo) over the concatenation of
/// `data`.
pub fn verify_token(token: &[u8], data: &[&[u8]]) -> TimeStamp {
    let v = cms::verify(token, Content::Encapsulated);
    let mut ts = TimeStamp { status: v.status.clone(), time: None, tsa: v.signer.as_ref().map(|c| c.subject.clone()).unwrap_or_default(), signer: v.signer.clone(), certs: v.certs.clone() };
    if v.econtent_type != "1.2.840.113549.1.9.16.1.4" {
        ts.status = Status::Invalid("not a time-stamp token".into());
        return ts;
    }
    let Some(info) = v.econtent.as_deref().and_then(parse_tstinfo) else {
        ts.status = Status::Invalid("bad TSTInfo".into());
        return ts;
    };
    ts.time = Some(info.time);
    let Some(h) = info.hash else {
        ts.status = Status::Unsupported("time-stamp imprint hash".into());
        return ts;
    };
    if h.digest(data) != info.imprint {
        ts.status = Status::DigestMismatch;
        return ts;
    }
    if ts.status == Status::Valid {
        if let Some(c) = &v.signer {
            if !c.eku.is_empty() && !c.eku.iter().any(|e| e == "1.3.6.1.5.5.7.3.8") {
                ts.status = Status::Invalid("TSA certificate is not for time stamping".into());
            }
        }
    }
    ts
}

/// Asks a time-stamp authority (http URL) to stamp `data`; returns the
/// token (a CMS ContentInfo).
pub fn request(url: &str, data: &[&[u8]], h: HashAlg) -> Result<Vec<u8>, String> {
    let nonce = super::random_bytes(8);
    let req = seq(&[int_bytes(&[1]), seq(&[alg_id(h.oid(), true), octets(&h.digest(data))]), int_bytes(&nonce), tlv(0x01, &[0xFF])]);
    let resp = crate::util::net::post(url, "application/timestamp-query", &req)?;
    let (r, _) = read(&resp).ok_or("bad time-stamp response")?;
    let f = children(r.value);
    let status = f.first().map(|s| children(s.value)).unwrap_or_default();
    let code = status.first().map(|c| c.value.iter().fold(0u32, |a, &b| (a << 8) | b as u32)).unwrap_or(99);
    if code > 1 {
        let text = status.get(1).map(|t| children(t.value).iter().map(|x| String::from_utf8_lossy(x.value).into_owned()).collect::<Vec<_>>().join("; ")).unwrap_or_default();
        return Err(format!("time-stamp authority refused the request (status {code}) {text}"));
    }
    let token = f.get(1).ok_or("time-stamp response without a token")?.raw.to_vec();
    let check = verify_token(&token, data);
    let info = cms::verify(&token, Content::Encapsulated).econtent.as_deref().and_then(parse_tstinfo);
    if let Some(i) = info {
        let strip = |v: &[u8]| v.iter().copied().skip_while(|&b| b == 0).collect::<Vec<u8>>();
        if i.nonce.as_deref().map(strip) != Some(strip(&nonce)) {
            return Err("time-stamp response nonce mismatch".into());
        }
    }
    match check.status {
        Status::Valid => Ok(token),
        s => Err(format!("time-stamp token does not verify: {s:?}")),
    }
}

/// The unsigned attribute carrying a signature time stamp.
pub fn token_attribute(token: &[u8]) -> Vec<u8> {
    seq(&[oid_der("1.2.840.113549.1.9.16.2.14"), super::asn1::set_of(&[token.to_vec()])])
}
