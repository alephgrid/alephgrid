//! The part of CBOR (RFC 8949) that COSE needs, encoded deterministically (RFC 8949 §4.2.1:
//! shortest lengths, definite lengths, map keys sorted by their encoded bytes) and decoded
//! strictly (definite lengths only, bounded depth, nothing left over).

use anyhow::{anyhow, bail, Result};

/// A CBOR data item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Uint(u64),
    /// The negative integer `-1 - n`.
    Nint(u64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Value>),
    Map(Vec<(Value, Value)>),
    Tag(u64, Box<Value>),
    Bool(bool),
    Null,
}

impl Value {
    pub fn int(i: i64) -> Value {
        if i >= 0 { Value::Uint(i as u64) } else { Value::Nint((-1 - i) as u64) }
    }

    pub fn text(s: &str) -> Value {
        Value::Text(s.to_string())
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Uint(u) => i64::try_from(*u).ok(),
            Value::Nint(n) => i64::try_from(*n).ok().map(|n| -1 - n),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Bytes(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    /// The value under integer key `key` of a map.
    pub fn get(&self, key: i64) -> Option<&Value> {
        match self {
            Value::Map(m) => m.iter().find(|(k, _)| k.as_int() == Some(key)).map(|(_, v)| v),
            _ => None,
        }
    }
}

fn head(out: &mut Vec<u8>, major: u8, n: u64) {
    let m = major << 5;
    if n < 24 {
        out.push(m | n as u8);
    } else if n <= 0xff {
        out.extend_from_slice(&[m | 24, n as u8]);
    } else if n <= 0xffff {
        out.push(m | 25);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else if n <= 0xffff_ffff {
        out.push(m | 26);
        out.extend_from_slice(&(n as u32).to_be_bytes());
    } else {
        out.push(m | 27);
        out.extend_from_slice(&n.to_be_bytes());
    }
}

/// The deterministic encoding of `v`.
pub fn encode(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    write(&mut out, v);
    out
}

fn write(out: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Uint(n) => head(out, 0, *n),
        Value::Nint(n) => head(out, 1, *n),
        Value::Bytes(b) => {
            head(out, 2, b.len() as u64);
            out.extend_from_slice(b);
        }
        Value::Text(s) => {
            head(out, 3, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        }
        Value::Array(a) => {
            head(out, 4, a.len() as u64);
            for x in a {
                write(out, x);
            }
        }
        Value::Map(m) => {
            let mut entries: Vec<(Vec<u8>, Vec<u8>)> = m.iter().map(|(k, v)| (encode(k), encode(v))).collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            head(out, 5, entries.len() as u64);
            for (k, v) in entries {
                out.extend_from_slice(&k);
                out.extend_from_slice(&v);
            }
        }
        Value::Tag(t, inner) => {
            head(out, 6, *t);
            write(out, inner);
        }
        Value::Bool(false) => out.push(0xf4),
        Value::Bool(true) => out.push(0xf5),
        Value::Null => out.push(0xf6),
    }
}

/// Decode exactly one data item filling `bytes`.
pub fn decode(bytes: &[u8]) -> Result<Value> {
    let mut at = 0;
    let v = read(bytes, &mut at, 0)?;
    if at != bytes.len() {
        bail!("{} byte(s) after the CBOR item", bytes.len() - at);
    }
    Ok(v)
}

fn take<'a>(b: &'a [u8], at: &mut usize, n: usize) -> Result<&'a [u8]> {
    let end = at.checked_add(n).filter(|e| *e <= b.len()).ok_or_else(|| anyhow!("CBOR ends early"))?;
    let s = &b[*at..end];
    *at = end;
    Ok(s)
}

fn read(b: &[u8], at: &mut usize, depth: usize) -> Result<Value> {
    if depth > 32 {
        bail!("CBOR nested too deeply");
    }
    let first = take(b, at, 1)?[0];
    let (major, info) = (first >> 5, first & 0x1f);
    let arg = |at: &mut usize| -> Result<u64> {
        Ok(match info {
            0..=23 => info as u64,
            24 => take(b, at, 1)?[0] as u64,
            25 => u16::from_be_bytes(take(b, at, 2)?.try_into().unwrap()) as u64,
            26 => u32::from_be_bytes(take(b, at, 4)?.try_into().unwrap()) as u64,
            27 => u64::from_be_bytes(take(b, at, 8)?.try_into().unwrap()),
            _ => bail!("indefinite or reserved CBOR lengths are not accepted"),
        })
    };
    let len = |n: u64| -> Result<usize> { usize::try_from(n).ok().filter(|n| *n <= b.len()).ok_or_else(|| anyhow!("CBOR length too large")) };
    Ok(match major {
        0 => Value::Uint(arg(at)?),
        1 => Value::Nint(arg(at)?),
        2 => {
            let n = len(arg(at)?)?;
            Value::Bytes(take(b, at, n)?.to_vec())
        }
        3 => {
            let n = len(arg(at)?)?;
            Value::Text(String::from_utf8(take(b, at, n)?.to_vec()).map_err(|_| anyhow!("CBOR text is not UTF-8"))?)
        }
        4 => {
            let n = len(arg(at)?)?;
            let mut a = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                a.push(read(b, at, depth + 1)?);
            }
            Value::Array(a)
        }
        5 => {
            let n = len(arg(at)?)?;
            let mut m = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                let k = read(b, at, depth + 1)?;
                let v = read(b, at, depth + 1)?;
                m.push((k, v));
            }
            Value::Map(m)
        }
        6 => {
            let t = arg(at)?;
            Value::Tag(t, Box::new(read(b, at, depth + 1)?))
        }
        _ => match first {
            0xf4 => Value::Bool(false),
            0xf5 => Value::Bool(true),
            0xf6 => Value::Null,
            _ => bail!("unsupported CBOR simple value or float 0x{first:02x}"),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Examples from RFC 8949 Appendix A.
    #[test]
    fn the_rfc_examples_encode_and_decode() {
        let cases: Vec<(Value, &str)> = vec![
            (Value::Uint(0), "00"),
            (Value::Uint(23), "17"),
            (Value::Uint(24), "1818"),
            (Value::Uint(100), "1864"),
            (Value::Uint(1000), "1903e8"),
            (Value::Uint(1_000_000), "1a000f4240"),
            (Value::Uint(1_000_000_000_000), "1b000000e8d4a51000"),
            (Value::Uint(u64::MAX), "1bffffffffffffffff"),
            (Value::int(-1), "20"),
            (Value::int(-10), "29"),
            (Value::int(-100), "3863"),
            (Value::int(-1000), "3903e7"),
            (Value::Bytes(vec![1, 2, 3, 4]), "4401020304"),
            (Value::text("a"), "6161"),
            (Value::text("IETF"), "6449455446"),
            (Value::text("\u{fc}"), "62c3bc"),
            (Value::Array(vec![]), "80"),
            (Value::Array(vec![Value::Uint(1), Value::Uint(2), Value::Uint(3)]), "83010203"),
            (Value::Map(vec![]), "a0"),
            (Value::Map(vec![(Value::Uint(3), Value::Uint(4)), (Value::Uint(1), Value::Uint(2))]), "a201020304"),
            (Value::Map(vec![(Value::text("b"), Value::Array(vec![Value::Uint(2), Value::Uint(3)])), (Value::text("a"), Value::Uint(1))]), "a26161016162820203"),
            (Value::Bool(false), "f4"),
            (Value::Bool(true), "f5"),
            (Value::Null, "f6"),
            (Value::Tag(1, Box::new(Value::Uint(1_363_896_240))), "c11a514b67b0"),
        ];
        for (v, hex) in cases {
            assert_eq!(crate::hex(&encode(&v)), hex, "{v:?}");
            let back = decode(&crate::unhex(hex).unwrap()).unwrap();
            assert_eq!(encode(&back), encode(&v), "{hex}");
        }
        assert!(decode(&crate::unhex("5f42010243030405ff").unwrap()).is_err(), "indefinite length");
        assert!(decode(&crate::unhex("0000").unwrap()).is_err(), "trailing bytes");
        assert!(decode(&crate::unhex("5a00000010").unwrap()).is_err(), "too long");
        assert_eq!(Value::int(-49).as_int(), Some(-49));
    }
}
