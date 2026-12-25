//! Public anchors of the receipt log, hash only (docs/SECURITY.md, "Public anchors").
//!
//! Each sealed checkpoint's SHA-256 (of its text: origin, size, root) can be sent to:
//!
//! * an **RFC 3161 time-stamping authority** (`--tsa-url`): the token it returns proves the
//!   hash existed at its time, signed by the authority. The token's message imprint, nonce and
//!   signature (with the certificate inside the token) are checked here; trust in the
//!   authority's certificate chain is checked with `openssl ts -verify -CAfile …` (the
//!   evidence pack names the files).
//! * **OpenTimestamps calendars** (`--ots-calendar`): the calendar commits the hash into a
//!   Bitcoin transaction within hours. The first answer is a pending proof; the server asks
//!   again later and keeps the upgraded proof, whose last step names a Bitcoin block whose
//!   Merkle root must equal the computed commitment (`ots verify` checks it against a node).
//!
//! Only hashes leave the server, only to URLs from its own configuration (an upgrade follows a
//! pending proof's calendar address only when it is one of the configured calendars), and the
//! workbook engine never takes part. Both are off unless set.

use anyhow::{anyhow, bail, Context, Result};
use alephgrid_auth::note::Note;
use duckdb::params;
use serde_json::{json, Value};
use sha2::{Digest, Sha256, Sha384, Sha512};

use crate::governance::tlog;
use crate::state::Shared;

// ------------------------------------------------------------------ DER

/// A minimal DER reader and writer: enough for RFC 3161 requests, responses and CMS.
pub mod der {
    use anyhow::{anyhow, bail, Result};

    pub const SEQUENCE: u8 = 0x30;
    pub const SET: u8 = 0x31;
    pub const INTEGER: u8 = 0x02;
    pub const BIT_STRING: u8 = 0x03;
    pub const OCTET_STRING: u8 = 0x04;
    pub const NULL: u8 = 0x05;
    pub const OID: u8 = 0x06;
    pub const BOOLEAN: u8 = 0x01;
    pub const GENERALIZED_TIME: u8 = 0x18;

    /// One element: its tag, its contents and all of its bytes.
    #[derive(Debug, Clone, Copy)]
    pub struct Tlv<'a> {
        pub tag: u8,
        pub body: &'a [u8],
        pub raw: &'a [u8],
    }

    /// Read one element from the start of `b`; returns it and what follows.
    pub fn read(b: &[u8]) -> Result<(Tlv<'_>, &[u8])> {
        if b.len() < 2 {
            bail!("DER ends early");
        }
        let tag = b[0];
        if tag & 0x1f == 0x1f {
            bail!("multi-byte DER tags are not supported");
        }
        let (len, head) = match b[1] {
            n if n < 0x80 => (n as usize, 2),
            0x80 => bail!("indefinite DER lengths are not allowed"),
            n => {
                let k = (n & 0x7f) as usize;
                if k > 4 || b.len() < 2 + k {
                    bail!("bad DER length");
                }
                (b[2..2 + k].iter().fold(0usize, |a, x| (a << 8) | *x as usize), 2 + k)
            }
        };
        let end = head.checked_add(len).filter(|e| *e <= b.len()).ok_or_else(|| anyhow!("DER element longer than its input"))?;
        Ok((Tlv { tag, body: &b[head..end], raw: &b[..end] }, &b[end..]))
    }

    /// The elements inside a constructed element's contents.
    pub fn children(mut b: &[u8]) -> Result<Vec<Tlv<'_>>> {
        let mut out = Vec::new();
        while !b.is_empty() {
            let (t, rest) = read(b)?;
            out.push(t);
            b = rest;
        }
        Ok(out)
    }

    /// Read exactly one element of `tag` filling `b`.
    pub fn expect(b: &[u8], tag: u8) -> Result<Tlv<'_>> {
        let (t, rest) = read(b)?;
        if t.tag != tag || !rest.is_empty() {
            bail!("expected DER tag 0x{tag:02x}, found 0x{:02x}", t.tag);
        }
        Ok(t)
    }

    pub fn encode(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        let n = body.len();
        if n < 0x80 {
            out.push(n as u8);
        } else {
            let bytes: Vec<u8> = n.to_be_bytes().iter().copied().skip_while(|b| *b == 0).collect();
            out.push(0x80 | bytes.len() as u8);
            out.extend_from_slice(&bytes);
        }
        out.extend_from_slice(body);
        out
    }

    /// A non-negative INTEGER from big-endian bytes.
    pub fn uint(bytes: &[u8]) -> Vec<u8> {
        let mut b: Vec<u8> = bytes.iter().copied().skip_while(|x| *x == 0).collect();
        if b.is_empty() || b[0] & 0x80 != 0 {
            b.insert(0, 0);
        }
        encode(INTEGER, &b)
    }

    pub fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
        encode(SEQUENCE, &parts.concat())
    }
}

/// OID contents (DER) this module knows.
mod oid {
    pub const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
    pub const SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
    pub const SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];
    pub const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
    pub const TST_INFO: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x01, 0x04];
    pub const MESSAGE_DIGEST: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x04];
    pub const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
    pub const RSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
    pub const RSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
    pub const RSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
    pub const EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
    pub const P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
    pub const P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
    pub const ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
    pub const ECDSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
}

// ------------------------------------------------------------------ RFC 3161

/// An RFC 3161 request for the SHA-256 `digest`, asking for the authority's certificate.
pub fn tsa_request(digest: &[u8; 32], nonce: &[u8]) -> Vec<u8> {
    let alg = der::seq(&[der::encode(der::OID, oid::SHA256), der::encode(der::NULL, &[])]);
    let imprint = der::seq(&[alg, der::encode(der::OCTET_STRING, digest)]);
    let mut parts = vec![der::uint(&[1]), imprint];
    if !nonce.is_empty() {
        parts.push(der::uint(nonce));
    }
    parts.push(der::encode(der::BOOLEAN, &[0xff]));
    der::seq(&parts)
}

/// What a checked time-stamp token says.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Stamp {
    /// When the authority stamped it (ms since the epoch).
    pub gen_time_ms: u64,
    pub serial: String,
    /// SHA-256 of the certificate whose key signed the token.
    pub signer_sha256: String,
    pub nonce: Option<String>,
}

fn int_bytes(t: &der::Tlv) -> Result<Vec<u8>> {
    if t.tag != der::INTEGER {
        bail!("expected an INTEGER");
    }
    Ok(t.body.iter().copied().skip_while(|b| *b == 0).collect())
}

/// `YYYYMMDDhhmmss[.f…]Z` as ms since the epoch. The bytes are an authority's answer: anything
/// that is not a real time from 1970 on is refused.
fn generalized_time(s: &[u8]) -> Result<u64> {
    let s = std::str::from_utf8(s).context("GeneralizedTime")?;
    let s = s.strip_suffix('Z').ok_or_else(|| anyhow!("GeneralizedTime must be UTC"))?;
    let (main, frac) = s.split_once('.').unwrap_or((s, "0"));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if main.len() != 14 || !digits(main) || !digits(frac) {
        bail!("bad GeneralizedTime");
    }
    let n = |a: usize, b: usize| main.as_bytes()[a..b].iter().fold(0i64, |v, c| v * 10 + (c - b'0') as i64);
    let (y, mo, d, h, mi, se) = (n(0, 4), n(4, 6), n(6, 8), n(8, 10), n(10, 12), n(12, 14));
    let month_days = match mo {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    // 60 is a leap second.
    if y < 1970 || !(1..=12).contains(&mo) || !(1..=month_days).contains(&d) || h > 23 || mi > 59 || se > 60 {
        bail!("bad GeneralizedTime");
    }
    // Days from civil (Howard Hinnant's algorithm).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let ms: u64 = format!("{:0<3}", &frac[..frac.len().min(3)]).parse().unwrap_or(0);
    Ok(((days * 86_400 + h * 3600 + mi * 60 + se) as u64) * 1000 + ms)
}

fn digest_of(alg: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    Ok(match alg {
        a if a == oid::SHA256 => Sha256::digest(data).to_vec(),
        a if a == oid::SHA384 => Sha384::digest(data).to_vec(),
        a if a == oid::SHA512 => Sha512::digest(data).to_vec(),
        _ => bail!("unsupported digest algorithm in the token"),
    })
}

/// The OID inside an AlgorithmIdentifier.
fn alg_oid<'a>(t: &der::Tlv<'a>) -> Result<&'a [u8]> {
    let c = der::children(t.body)?;
    c.first().filter(|o| o.tag == der::OID).map(|o| o.body).ok_or_else(|| anyhow!("an AlgorithmIdentifier starts with an OID"))
}

/// Verify a CMS signature with a certificate's public key.
fn verify_with_cert(cert: &der::Tlv, digest_alg: &[u8], sig_alg: &[u8], message: &[u8], signature: &[u8]) -> Result<()> {
    use ring::signature as rs;
    let tbs = der::children(cert.body)?.into_iter().next().ok_or_else(|| anyhow!("empty certificate"))?;
    let fields = der::children(tbs.body)?;
    let skip = usize::from(fields.first().is_some_and(|f| f.tag == 0xa0));
    let spki = fields.get(skip + 5).ok_or_else(|| anyhow!("a certificate without a public key"))?;
    let parts = der::children(spki.body)?;
    let (alg, key) = (parts.first().ok_or_else(|| anyhow!("bad key"))?, parts.get(1).ok_or_else(|| anyhow!("bad key"))?);
    if key.tag != der::BIT_STRING || key.body.is_empty() {
        bail!("bad public key");
    }
    let key_bytes = &key.body[1..];
    let alg_parts = der::children(alg.body)?;
    let key_oid = alg_parts.first().map(|o| o.body).unwrap_or(&[]);
    let verifier: &dyn rs::VerificationAlgorithm = if key_oid == oid::RSA {
        match (sig_alg, digest_alg) {
            (s, _) if s == oid::RSA_SHA256 => &rs::RSA_PKCS1_2048_8192_SHA256,
            (s, _) if s == oid::RSA_SHA384 => &rs::RSA_PKCS1_2048_8192_SHA384,
            (s, _) if s == oid::RSA_SHA512 => &rs::RSA_PKCS1_2048_8192_SHA512,
            (s, d) if s == oid::RSA && d == oid::SHA256 => &rs::RSA_PKCS1_2048_8192_SHA256,
            (s, d) if s == oid::RSA && d == oid::SHA384 => &rs::RSA_PKCS1_2048_8192_SHA384,
            (s, d) if s == oid::RSA && d == oid::SHA512 => &rs::RSA_PKCS1_2048_8192_SHA512,
            _ => bail!("unsupported RSA signature algorithm (RSA-PSS is not supported)"),
        }
    } else if key_oid == oid::EC_PUBLIC_KEY {
        let curve = alg_parts.get(1).map(|o| o.body).unwrap_or(&[]);
        match (curve, sig_alg) {
            (c, s) if c == oid::P256 && s == oid::ECDSA_SHA256 => &rs::ECDSA_P256_SHA256_ASN1,
            (c, s) if c == oid::P384 && s == oid::ECDSA_SHA384 => &rs::ECDSA_P384_SHA384_ASN1,
            _ => bail!("unsupported ECDSA curve or digest"),
        }
    } else {
        bail!("unsupported public key algorithm in the token's certificate");
    };
    rs::UnparsedPublicKey::new(verifier, key_bytes).verify(message, signature).map_err(|_| anyhow!("the signature does not verify"))
}

/// Check a time-stamp token (a CMS SignedData, or a whole response) for `digest`: the message
/// imprint, the nonce when given, the signed attributes and the signature with a certificate
/// carried in the token.
pub fn check_token(token_or_response: &[u8], digest: &[u8; 32], nonce: Option<&[u8]>) -> Result<Stamp> {
    let (outer, _) = der::read(token_or_response)?;
    let parts = der::children(outer.body)?;
    // A TimeStampResp is SEQUENCE { PKIStatusInfo, token }; a token is SEQUENCE { OID, [0] }.
    let token = if parts.first().is_some_and(|p| p.tag == der::SEQUENCE) {
        let status = der::children(parts[0].body)?;
        let code = status.first().map(int_bytes).transpose()?.unwrap_or_default();
        if code.len() > 1 || code.first().copied().unwrap_or(0) > 1 {
            bail!("the authority refused the request (status {code:?})");
        }
        *parts.get(1).ok_or_else(|| anyhow!("the response carries no token"))?
    } else {
        outer
    };
    let ci = der::children(token.body)?;
    if ci.first().map(|o| o.body) != Some(oid::SIGNED_DATA) {
        bail!("the token is not CMS SignedData");
    }
    let content = ci.get(1).filter(|c| c.tag == 0xa0).ok_or_else(|| anyhow!("the token has no content"))?;
    let sd = der::expect(content.body, der::SEQUENCE)?;
    let sd = der::children(sd.body)?;
    let encap = sd.get(2).ok_or_else(|| anyhow!("SignedData without content"))?;
    let encap = der::children(encap.body)?;
    if encap.first().map(|o| o.body) != Some(oid::TST_INFO) {
        bail!("the token does not hold a TSTInfo");
    }
    let econtent = encap.get(1).filter(|e| e.tag == 0xa0).ok_or_else(|| anyhow!("no TSTInfo"))?;
    let econtent = der::expect(econtent.body, der::OCTET_STRING)?.body;
    let tst = der::expect(econtent, der::SEQUENCE)?;
    let f = der::children(tst.body)?;
    // TSTInfo: version, policy, messageImprint, serialNumber, genTime, [accuracy], [ordering], [nonce], ...
    let imprint = der::children(f.get(2).ok_or_else(|| anyhow!("no message imprint"))?.body)?;
    if alg_oid(imprint.first().ok_or_else(|| anyhow!("no imprint algorithm"))?)? != oid::SHA256 {
        bail!("the imprint is not SHA-256");
    }
    if imprint.get(1).map(|h| h.body) != Some(&digest[..]) {
        bail!("the token stamps another hash");
    }
    let serial = alephgrid_auth::hex(&int_bytes(f.get(3).ok_or_else(|| anyhow!("no serial number"))?)?);
    let gen = f.get(4).filter(|t| t.tag == der::GENERALIZED_TIME).ok_or_else(|| anyhow!("no time"))?;
    let gen_time_ms = generalized_time(gen.body)?;
    let token_nonce = f.iter().skip(5).find(|t| t.tag == der::INTEGER).map(int_bytes).transpose()?;
    if let Some(n) = nonce {
        let want: Vec<u8> = n.iter().copied().skip_while(|b| *b == 0).collect();
        if token_nonce.as_deref() != Some(want.as_slice()) {
            bail!("the token's nonce is not the request's");
        }
    }
    // The signature: over the signed attributes (as a SET), which hold the digest of the TSTInfo.
    let certs: Vec<der::Tlv> = match sd.iter().find(|t| t.tag == 0xa0) {
        Some(c) => der::children(c.body)?,
        None => Vec::new(),
    };
    let signers = sd.last().filter(|t| t.tag == der::SET).ok_or_else(|| anyhow!("no signer"))?;
    let si = der::children(signers.body)?.into_iter().next().ok_or_else(|| anyhow!("no signer"))?;
    let si = der::children(si.body)?;
    let digest_alg = alg_oid(si.get(2).ok_or_else(|| anyhow!("no digest algorithm"))?)?;
    let (message, rest) = match si.get(3).filter(|t| t.tag == 0xa0) {
        Some(attrs) => {
            let md = der::children(attrs.body)?
                .into_iter()
                .find_map(|a| {
                    let p = der::children(a.body).ok()?;
                    (p.first()?.body == oid::MESSAGE_DIGEST).then(|| der::children(p.get(1)?.body).ok()?.first().map(|v| v.body.to_vec()))?
                })
                .ok_or_else(|| anyhow!("the signed attributes carry no message digest"))?;
            if md != digest_of(digest_alg, econtent)? {
                bail!("the signed attributes do not match the TSTInfo");
            }
            let mut set = attrs.raw.to_vec();
            set[0] = der::SET;
            (set, &si[4..])
        }
        None => (econtent.to_vec(), &si[3..]),
    };
    let sig_alg = alg_oid(rest.first().ok_or_else(|| anyhow!("no signature algorithm"))?)?;
    let signature = rest.get(1).filter(|t| t.tag == der::OCTET_STRING).ok_or_else(|| anyhow!("no signature"))?.body;
    let signer = certs.iter().find(|c| verify_with_cert(c, digest_alg, sig_alg, &message, signature).is_ok()).ok_or_else(|| anyhow!("no certificate in the token verifies its signature"))?;
    Ok(Stamp { gen_time_ms, serial, signer_sha256: alephgrid_auth::hex(&Sha256::digest(signer.raw)), nonce: token_nonce.map(|n| alephgrid_auth::hex(&n)) })
}

// ------------------------------------------------------------------ OpenTimestamps

/// The OpenTimestamps proof format: a tree of operations from a message to attestations.
pub mod ots {
    use anyhow::{anyhow, bail, Result};
    use sha2::{Digest, Sha256};

    /// The magic of a detached timestamp file (`.ots`).
    pub const MAGIC: &[u8] = b"\x00OpenTimestamps\x00\x00Proof\x00\xbf\x89\xe2\xe8\x84\xe8\x92\x94";
    pub const PENDING: [u8; 8] = [0x83, 0xdf, 0xe3, 0x0d, 0x2e, 0xf9, 0x0c, 0x8e];
    pub const BITCOIN: [u8; 8] = [0x05, 0x88, 0x96, 0x0d, 0x73, 0xd7, 0x19, 0x01];
    const MAX_MSG: usize = 4096;

    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    pub enum Op {
        Sha256,
        Append(Vec<u8>),
        Prepend(Vec<u8>),
        Reverse,
        Hexlify,
        /// An operation this code cannot compute (sha1, ripemd160, keccak256): its tag.
        Other(u8),
    }

    impl Op {
        fn tag(&self) -> u8 {
            match self {
                Op::Sha256 => 0x08,
                Op::Append(_) => 0xf0,
                Op::Prepend(_) => 0xf1,
                Op::Reverse => 0xf2,
                Op::Hexlify => 0xf3,
                Op::Other(t) => *t,
            }
        }

        pub fn apply(&self, msg: &[u8]) -> Result<Vec<u8>> {
            let out = match self {
                Op::Sha256 => Sha256::digest(msg).to_vec(),
                Op::Append(a) => [msg, a].concat(),
                Op::Prepend(p) => [&p[..], msg].concat(),
                Op::Reverse => msg.iter().rev().copied().collect(),
                Op::Hexlify => alephgrid_auth::hex(msg).into_bytes(),
                Op::Other(t) => bail!("operation 0x{t:02x} is not supported here; use the ots client"),
            };
            if out.len() > MAX_MSG {
                bail!("a message grew too long");
            }
            Ok(out)
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    pub enum Attestation {
        Pending(String),
        Bitcoin(u64),
        Unknown([u8; 8], Vec<u8>),
    }

    impl Attestation {
        fn serialize(&self, out: &mut Vec<u8>) {
            let (tag, payload) = match self {
                Attestation::Pending(uri) => {
                    let mut p = Vec::new();
                    varbytes(&mut p, uri.as_bytes());
                    (PENDING, p)
                }
                Attestation::Bitcoin(h) => {
                    let mut p = Vec::new();
                    varuint(&mut p, *h);
                    (BITCOIN, p)
                }
                Attestation::Unknown(t, p) => (*t, p.clone()),
            };
            out.extend_from_slice(&tag);
            varbytes(out, &payload);
        }
    }

    /// A timestamp of a message: attestations of it and operations leading to more.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct Timestamp {
        pub attestations: Vec<Attestation>,
        pub ops: Vec<(Op, Timestamp)>,
    }

    pub fn varuint(out: &mut Vec<u8>, mut v: u64) {
        while v >= 0x80 {
            out.push((v as u8 & 0x7f) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }

    fn varbytes(out: &mut Vec<u8>, b: &[u8]) {
        varuint(out, b.len() as u64);
        out.extend_from_slice(b);
    }

    struct Reader<'a> {
        b: &'a [u8],
        at: usize,
    }

    impl Reader<'_> {
        fn byte(&mut self) -> Result<u8> {
            let x = *self.b.get(self.at).ok_or_else(|| anyhow!("the proof ends early"))?;
            self.at += 1;
            Ok(x)
        }
        fn bytes(&mut self, n: usize) -> Result<&[u8]> {
            let end = self.at.checked_add(n).filter(|e| *e <= self.b.len()).ok_or_else(|| anyhow!("the proof ends early"))?;
            let s = &self.b[self.at..end];
            self.at = end;
            Ok(s)
        }
        fn varuint(&mut self) -> Result<u64> {
            let mut v: u64 = 0;
            for shift in (0..64).step_by(7) {
                let b = self.byte()?;
                v |= ((b & 0x7f) as u64) << shift;
                if b & 0x80 == 0 {
                    return Ok(v);
                }
            }
            bail!("a number in the proof is too long")
        }
        fn varbytes(&mut self, max: usize) -> Result<Vec<u8>> {
            let n = self.varuint()? as usize;
            if n > max {
                bail!("a field of the proof is too long");
            }
            Ok(self.bytes(n)?.to_vec())
        }
    }

    impl Timestamp {
        pub fn serialize(&self) -> Vec<u8> {
            let mut out = Vec::new();
            self.write(&mut out);
            out
        }

        fn write(&self, out: &mut Vec<u8>) {
            let mut atts = self.attestations.clone();
            atts.sort();
            let mut ops = self.ops.clone();
            ops.sort_by(|a, b| a.0.cmp(&b.0));
            let total = atts.len() + ops.len();
            let mut i = 0;
            for a in &atts {
                i += 1;
                if i < total {
                    out.push(0xff);
                }
                out.push(0x00);
                a.serialize(out);
            }
            for (op, stamp) in &ops {
                i += 1;
                if i < total {
                    out.push(0xff);
                }
                out.push(op.tag());
                if let Op::Append(a) | Op::Prepend(a) = op {
                    varbytes(out, a);
                }
                stamp.write(out);
            }
        }

        /// Parse a timestamp of `msg` (checking that every operation can be applied).
        pub fn parse(bytes: &[u8], msg: &[u8]) -> Result<Timestamp> {
            let mut r = Reader { b: bytes, at: 0 };
            let t = Timestamp::read(&mut r, msg, 0)?;
            if r.at != bytes.len() {
                bail!("bytes after the proof");
            }
            Ok(t)
        }

        fn read(r: &mut Reader, msg: &[u8], depth: usize) -> Result<Timestamp> {
            if depth > 256 {
                bail!("the proof is nested too deeply");
            }
            let mut t = Timestamp::default();
            loop {
                let mut tag = r.byte()?;
                let more = tag == 0xff;
                if more {
                    tag = r.byte()?;
                }
                if tag == 0x00 {
                    let kind: [u8; 8] = r.bytes(8)?.try_into().unwrap();
                    let payload = r.varbytes(8192)?;
                    let mut p = Reader { b: &payload, at: 0 };
                    t.attestations.push(match kind {
                        PENDING => Attestation::Pending(String::from_utf8(p.varbytes(1000)?).map_err(|_| anyhow!("a calendar address is not UTF-8"))?),
                        BITCOIN => Attestation::Bitcoin(p.varuint()?),
                        _ => Attestation::Unknown(kind, payload.clone()),
                    });
                } else {
                    let op = match tag {
                        0x08 => Op::Sha256,
                        0xf0 => Op::Append(r.varbytes(MAX_MSG)?),
                        0xf1 => Op::Prepend(r.varbytes(MAX_MSG)?),
                        0xf2 => Op::Reverse,
                        0xf3 => Op::Hexlify,
                        0x02 | 0x03 | 0x67 => Op::Other(tag),
                        _ => bail!("unknown operation 0x{tag:02x} in the proof"),
                    };
                    let next = match &op {
                        Op::Other(_) => Vec::new(),
                        o => o.apply(msg)?,
                    };
                    t.ops.push((op, Timestamp::read(r, &next, depth + 1)?));
                }
                if !more {
                    return Ok(t);
                }
            }
        }

        /// Merge another timestamp of the same message into this one.
        pub fn merge(&mut self, other: Timestamp) {
            for a in other.attestations {
                if !self.attestations.contains(&a) {
                    self.attestations.push(a);
                }
            }
            for (op, stamp) in other.ops {
                match self.ops.iter_mut().find(|(o, _)| *o == op) {
                    Some((_, mine)) => mine.merge(stamp),
                    None => self.ops.push((op, stamp)),
                }
            }
        }

        /// Every attestation with the message it attests: `(message, attestation)`.
        pub fn attested(&self, msg: &[u8]) -> Result<Vec<(Vec<u8>, Attestation)>> {
            let mut out: Vec<(Vec<u8>, Attestation)> = self.attestations.iter().map(|a| (msg.to_vec(), a.clone())).collect();
            for (op, stamp) in &self.ops {
                if let Ok(next) = op.apply(msg) {
                    out.extend(stamp.attested(&next)?);
                }
            }
            Ok(out)
        }

        /// Replace the subtree at the node whose message is `at` (merging `upgrade` there).
        pub fn upgrade_at(&mut self, msg: &[u8], at: &[u8], upgrade: &Timestamp) -> bool {
            if msg == at {
                self.merge(upgrade.clone());
                return true;
            }
            let mut done = false;
            for (op, stamp) in &mut self.ops {
                if let Ok(next) = op.apply(msg) {
                    done |= stamp.upgrade_at(&next, at, upgrade);
                }
            }
            done
        }
    }

    /// A detached timestamp file for a file whose SHA-256 is `digest`.
    pub fn file(digest: &[u8; 32], t: &Timestamp) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        varuint(&mut out, 1);
        out.push(0x08);
        out.extend_from_slice(digest);
        out.extend_from_slice(&t.serialize());
        out
    }

    /// Parse a detached timestamp file: the file's SHA-256 and its timestamp.
    pub fn parse_file(bytes: &[u8]) -> Result<([u8; 32], Timestamp)> {
        let rest = bytes.strip_prefix(MAGIC).ok_or_else(|| anyhow!("not an OpenTimestamps proof"))?;
        let (&version, rest) = rest.split_first().ok_or_else(|| anyhow!("the proof ends early"))?;
        if version != 1 {
            bail!("OpenTimestamps proof version {version} is not supported");
        }
        let (&op, rest) = rest.split_first().ok_or_else(|| anyhow!("the proof ends early"))?;
        if op != 0x08 || rest.len() < 32 {
            bail!("only SHA-256 file proofs are supported");
        }
        let digest: [u8; 32] = rest[..32].try_into().unwrap();
        Ok((digest, Timestamp::parse(&rest[32..], &digest)?))
    }
}

// ------------------------------------------------------------------ the server's anchors

/// The SHA-256 of a checkpoint's text (what is anchored).
pub fn checkpoint_digest(cp: &tlog::CheckpointRow) -> Result<[u8; 32]> {
    Ok(Sha256::digest(Note::parse(&cp.note)?.text.as_bytes()).into())
}

fn http() -> Option<reqwest::Client> {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).redirect(reqwest::redirect::Policy::none()).user_agent("alephgrid").build().ok()
}

#[allow(clippy::too_many_arguments)]
fn save(state: &Shared, id: &str, size: u64, kind: &str, service: &str, digest: &[u8; 32], proof: Option<&[u8]>, st: &str, detail: &Value) -> Result<()> {
    let now = crate::auth::now_ms() as i64;
    let proof = proof.map(alephgrid_auth::merkle::b64);
    state.auth.store.txn_retry(|c| {
        if c.execute("UPDATE log_anchors SET proof = coalesce(?, proof), state = ?, detail = ?, updated_at_ms = ? WHERE id = ?", params![proof, st, detail.to_string(), now, id])? == 0 {
            c.execute(
                "INSERT INTO log_anchors (id, size, kind, service, digest, proof, state, detail, at_ms, updated_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![id, size as i64, kind, service, alephgrid_auth::hex(digest), proof, st, detail.to_string(), now, now],
            )?;
        }
        Ok(())
    })
}

/// A stored anchor.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Anchor {
    pub id: String,
    pub size: u64,
    pub kind: String,
    pub service: String,
    pub digest: String,
    /// The token (RFC 3161) or proof (OpenTimestamps), base64.
    pub proof: Option<String>,
    pub state: String,
    pub detail: Value,
    pub at_ms: u64,
}

pub fn list(state: &Shared, size: Option<u64>, limit: usize) -> Result<Vec<Anchor>> {
    let (filter, p): (&str, Vec<i64>) = match size {
        Some(s) => ("WHERE size = ?", vec![s as i64]),
        None => ("", vec![]),
    };
    state.auth.store.txn(|c| {
        let mut s = c.prepare(&format!("SELECT id, size, kind, service, digest, proof, state, detail, at_ms FROM log_anchors {filter} ORDER BY size DESC, id LIMIT {limit}"))?;
        let rows = s.query_map(duckdb::params_from_iter(p.iter()), |r| {
            Ok(Anchor {
                id: r.get(0)?,
                size: r.get::<_, i64>(1)? as u64,
                kind: r.get(2)?,
                service: r.get(3)?,
                digest: r.get(4)?,
                proof: r.get(5)?,
                state: r.get(6)?,
                detail: serde_json::from_str(&r.get::<_, Option<String>>(7)?.unwrap_or_default()).unwrap_or(Value::Null),
                at_ms: r.get::<_, i64>(8)? as u64,
            })
        })?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })
}

/// Whether the server sends sealed checkpoints to any public anchor (`--tsa-url` or
/// `--ots-calendar`).
pub fn configured(config: &crate::state::Config) -> bool {
    config.tsa_url.is_some() || !config.ots_calendars.is_empty()
}

/// Stamp the newest sealed checkpoint where it is not stamped yet, and upgrade pending
/// OpenTimestamps proofs (at most once an hour).
pub async fn run(state: &Shared) {
    if !configured(&state.config) {
        return;
    }
    let st = state.clone();
    let Ok(Ok(Some(cp))) = tokio::task::spawn_blocking(move || tlog::latest_sealed(&st.auth.store)).await else { return };
    let st = state.clone();
    let have: Vec<String> = match tokio::task::spawn_blocking(move || list(&st, Some(cp.size), 100)).await {
        Ok(Ok(v)) => v.into_iter().map(|a| a.id).collect(),
        _ => return,
    };
    let Ok(digest) = checkpoint_digest(&cp) else { return };
    if let Some(url) = state.config.tsa_url.clone() {
        let id = format!("{}-rfc3161", cp.size);
        if !have.contains(&id) {
            if let Err(e) = stamp_tsa(state, &id, cp.size, &url, &digest).await {
                tracing::warn!("time-stamping checkpoint {} at {url}: {e:#}", cp.size);
                let (st, i, u) = (state.clone(), id.clone(), url.clone());
                let _ = tokio::task::spawn_blocking(move || save(&st, &i, cp.size, "rfc3161", &u, &digest, None, "failed", &json!({ "error": format!("{e:#}") }))).await;
            }
        }
    }
    for (n, url) in state.config.ots_calendars.clone().into_iter().enumerate() {
        let id = format!("{}-ots-{n}", cp.size);
        if have.contains(&id) {
            continue;
        }
        if let Err(e) = submit_ots(state, &id, cp.size, &url, &digest).await {
            tracing::warn!("submitting checkpoint {} to {url}: {e:#}", cp.size);
            let (st, i, u) = (state.clone(), id.clone(), url.clone());
            let _ = tokio::task::spawn_blocking(move || save(&st, &i, cp.size, "ots", &u, &digest, None, "failed", &json!({ "error": format!("{e:#}") }))).await;
        }
    }
    static LAST_UPGRADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = crate::auth::now_ms();
    if now.saturating_sub(LAST_UPGRADE.load(std::sync::atomic::Ordering::Relaxed)) >= 3_600_000 {
        LAST_UPGRADE.store(now, std::sync::atomic::Ordering::Relaxed);
        upgrade_pending(state).await;
    }
}

async fn stamp_tsa(state: &Shared, id: &str, size: u64, url: &str, digest: &[u8; 32]) -> Result<()> {
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|e| anyhow!("random source: {e}"))?;
    nonce[0] &= 0x7f;
    let client = http().ok_or_else(|| anyhow!("no HTTP client"))?;
    let res = client.post(url).header("content-type", "application/timestamp-query").body(tsa_request(digest, &nonce)).send().await.context("unreachable")?;
    if !res.status().is_success() {
        bail!("answered {}", res.status());
    }
    let body = res.bytes().await?.to_vec();
    if body.len() > 1 << 20 {
        bail!("the answer is too large");
    }
    let stamp = check_token(&body, digest, Some(&nonce))?;
    let (st, id, url, digest) = (state.clone(), id.to_string(), url.to_string(), *digest);
    tokio::task::spawn_blocking(move || save(&st, &id, size, "rfc3161", &url, &digest, Some(&body), "stamped", &json!(stamp))).await?
}

async fn submit_ots(state: &Shared, id: &str, size: u64, url: &str, digest: &[u8; 32]) -> Result<()> {
    let client = http().ok_or_else(|| anyhow!("no HTTP client"))?;
    let res = client.post(format!("{}/digest", url.trim_end_matches('/'))).header("accept", "application/vnd.opentimestamps.v1").body(digest.to_vec()).send().await.context("unreachable")?;
    if !res.status().is_success() {
        bail!("answered {}", res.status());
    }
    let body = res.bytes().await?.to_vec();
    if body.len() > 64 * 1024 {
        bail!("the answer is too large");
    }
    let t = ots::Timestamp::parse(&body, digest)?;
    let detail = ots_detail(&t, digest)?;
    let st_name = if detail["bitcoin"].as_array().is_some_and(|b| !b.is_empty()) { "bitcoin" } else { "pending" };
    let (st, id, url, digest, proof) = (state.clone(), id.to_string(), url.to_string(), *digest, t.serialize());
    tokio::task::spawn_blocking(move || save(&st, &id, size, "ots", &url, &digest, Some(&proof), st_name, &detail)).await?
}

/// What an OpenTimestamps proof attests: Bitcoin blocks (with the Merkle root each must
/// have) and calendars still pending.
pub fn ots_detail(t: &ots::Timestamp, digest: &[u8; 32]) -> Result<Value> {
    let mut bitcoin = Vec::new();
    let mut pending = Vec::new();
    for (msg, a) in t.attested(digest)? {
        match a {
            ots::Attestation::Bitcoin(h) => {
                let reversed: Vec<u8> = msg.iter().rev().copied().collect();
                bitcoin.push(json!({ "height": h, "merkle_root": alephgrid_auth::hex(&reversed), "commitment": alephgrid_auth::hex(&msg) }));
            }
            ots::Attestation::Pending(uri) => pending.push(json!({ "calendar": uri, "commitment": alephgrid_auth::hex(&msg) })),
            ots::Attestation::Unknown(..) => {}
        }
    }
    Ok(json!({ "bitcoin": bitcoin, "pending": pending }))
}

/// Ask the calendars again for proofs still pending; only addresses among the configured
/// calendars are followed.
async fn upgrade_pending(state: &Shared) {
    let st = state.clone();
    let Ok(Ok(all)) = tokio::task::spawn_blocking(move || list(&st, None, 500)).await else { return };
    let Some(client) = http() else { return };
    for a in all.into_iter().filter(|a| a.kind == "ots" && a.state == "pending") {
        let (Some(proof), Ok(digest)) = (a.proof.as_deref(), alephgrid_auth::merkle::unhex_hash(&a.digest)) else { continue };
        let Ok(bytes) = base64_decode(proof) else { continue };
        let Ok(mut t) = ots::Timestamp::parse(&bytes, &digest) else { continue };
        let Ok(attested) = t.attested(&digest) else { continue };
        let mut changed = false;
        for (msg, att) in attested {
            let ots::Attestation::Pending(uri) = att else { continue };
            let uri = uri.trim_end_matches('/').to_string();
            if !state.config.ots_calendars.iter().any(|c| c.trim_end_matches('/') == uri) {
                continue;
            }
            let Ok(res) = client.get(format!("{uri}/timestamp/{}", alephgrid_auth::hex(&msg))).header("accept", "application/vnd.opentimestamps.v1").send().await else { continue };
            if !res.status().is_success() {
                continue;
            }
            let Ok(body) = res.bytes().await else { continue };
            if let Ok(up) = ots::Timestamp::parse(&body, &msg) {
                changed |= t.upgrade_at(&digest, &msg, &up);
            }
        }
        if changed {
            let Ok(detail) = ots_detail(&t, &digest) else { continue };
            let st_name = if detail["bitcoin"].as_array().is_some_and(|b| !b.is_empty()) { "bitcoin" } else { "pending" };
            let (st, proof) = (state.clone(), t.serialize());
            let _ = tokio::task::spawn_blocking(move || save(&st, &a.id, a.size, "ots", &a.service, &digest, Some(&proof), st_name, &detail)).await;
        }
    }
}

fn base64_decode(s: &str) -> Result<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s.trim()).map_err(|_| anyhow!("not base64"))
}

/// Check a stored anchor offline against the checkpoint text it is for: an RFC 3161 token's
/// imprint and signature; an OpenTimestamps proof's operations (returns what it attests).
pub fn check(kind: &str, checkpoint_text: &str, proof_b64: &str) -> Result<Value> {
    let digest: [u8; 32] = Sha256::digest(checkpoint_text.as_bytes()).into();
    let bytes = base64_decode(proof_b64)?;
    match kind {
        "rfc3161" => Ok(json!(check_token(&bytes, &digest, None)?)),
        "ots" => ots_detail(&ots::Timestamp::parse(&bytes, &digest)?, &digest),
        other => bail!("unknown anchor kind {other:?}"),
    }
}

/// The anchors as Administration shows them.
pub fn status(state: &Shared) -> Result<Value> {
    let recent = list(state, None, 20)?;
    Ok(json!({
        "tsa": state.config.tsa_url,
        "ots_calendars": state.config.ots_calendars,
        "recent": recent.iter().map(|a| json!({ "size": a.size, "kind": a.kind, "service": a.service, "state": a.state, "at_ms": a.at_ms, "detail": a.detail })).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timestamp_request_matches_openssl() {
        // `openssl ts -query -digest <hex> -sha256 -cert -no_nonce` for the digest below
        // (OpenSSL 4.1). OpenSSL writes NULL parameters in the hash's AlgorithmIdentifier;
        // RFC 3161 leaves them open and RFC 5754 has every reader accept NULL, so authorities
        // take what the most common client sends.
        let digest: [u8; 32] = alephgrid_auth::merkle::unhex_hash("5dc9da79a70659a9ad559cb701ded9a2ab9d823aad2f4960cfe370eff4604328").unwrap();
        assert_eq!(alephgrid_auth::hex(&tsa_request(&digest, &[])), OPENSSL_QUERY);
        let with_nonce = tsa_request(&digest, &[0x01, 0x02]);
        let (t, rest) = der::read(&with_nonce).unwrap();
        assert!(rest.is_empty() && t.tag == der::SEQUENCE);
        assert_eq!(der::children(t.body).unwrap().len(), 4);
        assert_eq!(generalized_time(b"20231114221320.123Z").unwrap(), 1_700_000_000_123);
        assert_eq!(generalized_time(b"19700101000000Z").unwrap(), 0);
    }

    /// A time-stamp response for `digest` whose time is `time`, up to where the time is read.
    fn response_with_time(digest: &[u8; 32], time: &[u8]) -> Vec<u8> {
        use der::*;
        let imprint = seq(&[seq(&[encode(OID, oid::SHA256)]), encode(OCTET_STRING, digest)]);
        let tst = seq(&[uint(&[1]), encode(OID, &[0x2a]), imprint, uint(&[7]), encode(GENERALIZED_TIME, time)]);
        let encap = seq(&[encode(OID, oid::TST_INFO), encode(0xa0, &encode(OCTET_STRING, &tst))]);
        let signed = seq(&[uint(&[3]), encode(SET, &[]), encap, encode(SET, &[])]);
        let token = seq(&[encode(OID, oid::SIGNED_DATA), encode(0xa0, &signed)]);
        seq(&[seq(&[uint(&[0])]), token])
    }

    #[test]
    fn a_malformed_time_in_a_stamp_is_refused_without_a_panic() {
        let digest = [7u8; 32];
        for time in ["20231114221320.é9Z", "20231114221320.12éZ", "20231114221320.Z", "20231114221320.-1Z", "00000101000000Z", "20231314221320Z", "20230229000000Z", "20231114241320Z", "2023111422132Z", "é231114221320Z", "Z", ""] {
            assert!(generalized_time(time.as_bytes()).is_err(), "{time:?}");
            let e = check_token(&response_with_time(&digest, time.as_bytes()), &digest, None).unwrap_err();
            assert!(format!("{e:#}").contains("GeneralizedTime"), "{time:?}: {e:#}");
        }
        assert_eq!(generalized_time(b"20240229000000.5Z").unwrap(), 1_709_164_800_500);
        // A real time gets as far as the signature.
        let e = check_token(&response_with_time(&digest, b"20231114221320Z"), &digest, None).unwrap_err();
        assert!(format!("{e:#}").contains("no signer"), "{e:#}");
    }

    const OPENSSL_QUERY: &str = "30390201013031300d0609608648016503040201050004205dc9da79a70659a9ad559cb701ded9a2ab9d823aad2f4960cfe370eff46043280101ff";

    #[test]
    fn opentimestamps_proofs_round_trip_and_upgrade() {
        use ots::*;
        let digest: [u8; 32] = Sha256::digest(b"checkpoint").into();
        let pending = Timestamp { attestations: vec![], ops: vec![(Op::Append(vec![1, 2]), Timestamp { attestations: vec![], ops: vec![(Op::Sha256, Timestamp { attestations: vec![Attestation::Pending("https://a.example".into())], ops: vec![] })] })] };
        let bytes = pending.serialize();
        // append(0102), sha256, pending("https://a.example"): written by hand from the format.
        let mut want = vec![0xf0, 0x02, 0x01, 0x02, 0x08, 0x00];
        want.extend_from_slice(&PENDING);
        want.extend_from_slice(&[0x12, 0x11]);
        want.extend_from_slice(b"https://a.example");
        assert_eq!(bytes, want);
        let back = Timestamp::parse(&bytes, &digest).unwrap();
        assert_eq!(back, pending);
        let file = ots::file(&digest, &back);
        assert_eq!(parse_file(&file).unwrap(), (digest, pending.clone()));
        // The calendar's upgrade: from the pending commitment, sha256 then a Bitcoin block.
        let commitment = Sha256::digest([&digest[..], &[1, 2]].concat()).to_vec();
        let up = Timestamp { attestations: vec![], ops: vec![(Op::Sha256, Timestamp { attestations: vec![Attestation::Bitcoin(358_391)], ops: vec![] })] };
        let mut t = back.clone();
        assert!(t.upgrade_at(&digest, &commitment, &up));
        let d = ots_detail(&t, &digest).unwrap();
        assert_eq!(d["bitcoin"][0]["height"], 358_391);
        assert_eq!(d["bitcoin"][0]["commitment"], alephgrid_auth::hex(&Sha256::digest(&commitment)));
        assert_eq!(Timestamp::parse(&t.serialize(), &digest).unwrap(), t);
        let mut v = Vec::new();
        varuint(&mut v, 358_391);
        assert_eq!(v, vec![0xf7, 0xef, 0x15]);
    }
}
