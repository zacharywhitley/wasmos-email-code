//! Awareness sub-cap implementation.
//!
//! Awareness is yrs's ephemeral presence protocol — separate from
//! the CRDT proper, so its state does not participate in
//! `export-state` / `apply-delta`. Instead each peer publishes an
//! opaque state blob keyed by client-id; peers exchange awareness
//! updates on a side channel.
//!
//! Our WIT interface exposes awareness as `set-local / get / peers /
//! keys`, keyed by `list<u8>` peer-ids. We serialise the local state
//! as a JSON object `{ "<key>": "<base64-bytes>", ... }` so the
//! value bytes round-trip through yrs's string-typed local state
//! without losing arbitrary binary payloads.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use yrs::sync::Awareness;
use yrs::ClientID;

use wasmos_crdt_provider::CrdtAwareness;
use wasmos_crdt_types::CrdtError;

/// `Arc<Mutex<_>>` because awareness's mutating methods need
/// `&mut self` and we want the same live awareness state shared
/// between the doc and any `open_awareness` handles the caller gets
/// over its lifetime.
pub(crate) type SharedAwareness = Arc<Mutex<Awareness>>;

/// Reversible peer-id encoding: `ClientID` is a 53-bit `u64`; we
/// encode as 8-byte LE for the `list<u8>` wire type.
pub(crate) fn encode_client_id(id: ClientID) -> Vec<u8> {
    id.get().to_le_bytes().to_vec()
}

pub(crate) fn decode_client_id(bytes: &[u8]) -> Result<ClientID, CrdtError> {
    let arr: [u8; 8] = bytes.try_into().map_err(|_| {
        CrdtError::InvalidDelta(format!(
            "yrs client-id must be 8 bytes (u64 LE); got {} byte(s)",
            bytes.len()
        ))
    })?;
    let v = u64::from_le_bytes(arr);
    if (v & (u64::MAX << 53)) != 0 {
        return Err(CrdtError::InvalidDelta(format!(
            "yrs client-id must fit in 53 bits; got {v}"
        )));
    }
    Ok(ClientID::new(v))
}

pub(crate) struct YrsAwarenessAdapter {
    inner: SharedAwareness,
}

impl YrsAwarenessAdapter {
    pub(crate) fn new(inner: SharedAwareness) -> Self {
        Self { inner }
    }

    fn with_local_state<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&mut HashMap<String, String>) -> R,
    {
        let mut a = self.inner.lock().expect("awareness mutex poisoned");
        let raw = a.local_state_raw();
        let mut state: HashMap<String, String> = raw
            .as_deref()
            .and_then(mini_json_from_str)
            .unwrap_or_default();
        let out = f(&mut state);
        let json = mini_json_to_string(&state);
        a.set_local_state_raw(json);
        out
    }

    /// Walk the awareness map and find a specific client's decoded
    /// state. Uses `iter()` to enumerate (`clients()` was removed in
    /// yrs 0.27's built-in awareness).
    fn read_state(&self, target: ClientID) -> Option<HashMap<String, String>> {
        let a = self.inner.lock().expect("awareness mutex poisoned");
        for (cid, cs) in a.iter() {
            if cid == target {
                let json = cs.data.as_deref()?;
                return mini_json_from_str(json);
            }
        }
        None
    }
}

impl CrdtAwareness for YrsAwarenessAdapter {
    fn set_local(&mut self, key: &str, value: &[u8]) -> Result<(), CrdtError> {
        let encoded = b64_encode(value);
        self.with_local_state(|state| {
            state.insert(key.to_string(), encoded);
        });
        Ok(())
    }

    fn get(&self, peer_id: &[u8], key: &str) -> Option<Vec<u8>> {
        let client = decode_client_id(peer_id).ok()?;
        let state = self.read_state(client)?;
        let encoded = state.get(key)?;
        b64_decode(encoded).ok()
    }

    fn peers(&self) -> Vec<Vec<u8>> {
        let a = self.inner.lock().expect("awareness mutex poisoned");
        a.iter().map(|(cid, _)| encode_client_id(cid)).collect()
    }

    fn keys(&self, peer_id: &[u8]) -> Vec<String> {
        let Ok(client) = decode_client_id(peer_id) else {
            return Vec::new();
        };
        self.read_state(client)
            .map(|s| s.into_keys().collect())
            .unwrap_or_default()
    }
}

// --- Minimal JSON + base64 helpers ---------------------------------
//
// Awareness state is small (a handful of small binary values) so
// hand-rolled encoders keep this crate's dependency graph tight and
// side-step serde_json entirely.
//
// The JSON grammar we accept is intentionally narrow: a flat object
// `{"k1":"v1","k2":"v2"}` with string keys and string values (all
// binary is base64-encoded before it reaches here). No escapes;
// awareness keys are short identifiers by convention.

fn mini_json_from_str(s: &str) -> Option<HashMap<String, String>> {
    let s = s.trim();
    let inner = s.strip_prefix('{').and_then(|s| s.strip_suffix('}'))?;
    if inner.trim().is_empty() {
        return Some(HashMap::new());
    }
    let mut out = HashMap::new();
    for entry in inner.split(',') {
        let entry = entry.trim();
        let (k, v) = entry.split_once(':')?;
        let k = k.trim().strip_prefix('"')?.strip_suffix('"')?.to_string();
        let v = v.trim().strip_prefix('"')?.strip_suffix('"')?.to_string();
        out.insert(k, v);
    }
    Some(out)
}

fn mini_json_to_string(map: &HashMap<String, String>) -> String {
    let mut entries: Vec<_> = map.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let body = entries
        .into_iter()
        .map(|(k, v)| format!("\"{k}\":\"{v}\""))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{{body}}}")
}

fn b64_encode(input: &[u8]) -> String {
    const CHARS: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let (b0, b1, b2) = match chunk {
            [a] => (*a, 0, 0),
            [a, b] => (*a, *b, 0),
            [a, b, c] => (*a, *b, *c),
            _ => unreachable!(),
        };
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(CHARS[((n >> 18) & 0x3F) as usize] as char);
        out.push(CHARS[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(CHARS[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(CHARS[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn b64_decode(input: &str) -> Result<Vec<u8>, ()> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let bytes = input.as_bytes();
    let val_of = |c: u8| -> Result<u32, ()> {
        Ok(match c {
            b'A'..=b'Z' => u32::from(c - b'A'),
            b'a'..=b'z' => u32::from(c - b'a') + 26,
            b'0'..=b'9' => u32::from(c - b'0') + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(()),
        })
    };
    let mut i = 0;
    while i + 4 <= bytes.len() {
        let (c0, c1, c2, c3) = (bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]);
        let v0 = val_of(c0)?;
        let v1 = val_of(c1)?;
        let v2 = if c2 == b'=' { 0 } else { val_of(c2)? };
        let v3 = if c3 == b'=' { 0 } else { val_of(c3)? };
        // Pack into a 24-bit number, high six bits at the top.
        let n = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        // Always emit the top byte — the header ate the padding bits
        // if any.
        out.push(((n >> 16) & 0xFF) as u8);
        if c2 != b'=' {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if c3 != b'=' {
            out.push((n & 0xFF) as u8);
        }
        i += 4;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b64_roundtrip_simple() {
        let cases: &[&[u8]] = &[b"", b"a", b"ab", b"abc", b"abcd", b"\0\xff\x10\x7f"];
        for case in cases {
            let enc = b64_encode(case);
            let dec = b64_decode(&enc).unwrap();
            assert_eq!(&dec[..], *case, "roundtrip failed for {case:?}");
        }
    }

    #[test]
    fn json_helper_roundtrip() {
        let mut m = HashMap::new();
        m.insert("a".to_string(), "AAA=".to_string());
        m.insert("b".to_string(), "BBB=".to_string());
        let s = mini_json_to_string(&m);
        let parsed = mini_json_from_str(&s).unwrap();
        assert_eq!(parsed, m);
    }

    #[test]
    fn json_helper_handles_empty() {
        let parsed = mini_json_from_str("{}").unwrap();
        assert!(parsed.is_empty());
    }

    #[test]
    fn client_id_roundtrip() {
        let orig = ClientID::new(0x1F_FFFF_FFFF_FFFF); // max 53-bit
        let encoded = encode_client_id(orig);
        assert_eq!(encoded.len(), 8);
        let decoded = decode_client_id(&encoded).unwrap();
        assert_eq!(decoded, orig);
    }

    #[test]
    fn oversized_client_id_rejected() {
        let bytes = (1u64 << 54).to_le_bytes();
        assert!(decode_client_id(&bytes).is_err());
    }
}
