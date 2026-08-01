//! Hex serde helper for fixed-size 32-byte digests.
//!
//! Used by [`crate::identity::ComponentDigest`] and [`crate::envelope::Integrity`]
//! so digests round-trip through JSON as readable lowercase hex rather than
//! base64 or a byte array.

use serde::{Deserialize, Deserializer, Serializer};

pub fn serialize<S: Serializer>(bytes: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
    let mut buf = [0u8; 64];
    for (i, byte) in bytes.iter().enumerate() {
        buf[i * 2] = to_hex_nibble(byte >> 4);
        buf[i * 2 + 1] = to_hex_nibble(byte & 0x0f);
    }
    let hex = std::str::from_utf8(&buf).expect("hex output is ASCII");
    s.serialize_str(hex)
}

pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
    let s = String::deserialize(d)?;
    if s.len() != 64 {
        return Err(serde::de::Error::custom("expected 64 hex chars"));
    }
    let mut out = [0u8; 32];
    for (i, chunk) in s.as_bytes().chunks_exact(2).enumerate() {
        let hi = from_hex_nibble(chunk[0]).map_err(serde::de::Error::custom)?;
        let lo = from_hex_nibble(chunk[1]).map_err(serde::de::Error::custom)?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

const fn to_hex_nibble(n: u8) -> u8 {
    match n {
        0..=9 => b'0' + n,
        10..=15 => b'a' + (n - 10),
        _ => b'?',
    }
}

const fn from_hex_nibble(c: u8) -> Result<u8, &'static str> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err("invalid hex character"),
    }
}
