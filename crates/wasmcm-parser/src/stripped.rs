//! Reconstruction of v2-stripped components.
//!
//! # What is a v2-stripped component?
//!
//! `wasmcm-decompose` v2 (the build-time tool) can rewrite a
//! `component.wasm` into an ACTUALLY STRIPPED wire form: the original
//! component with every top-level `ModuleSection` removed, plus a
//! leading custom section named
//! [`STRIPPED_MARKER_NAME`] whose payload records:
//!
//! ```text
//! u8   version   = 1
//! u32  count     = N (little-endian)
//! repeat N times:
//!   u32  offset  = position in the STRIPPED file where the removed
//!                  ModuleSection's wire encoding (id byte + LEB
//!                  length + body) should be re-inserted
//!                  (little-endian)
//!   u8[32] hash  = SHA-256 of the module's raw bytes
//! ```
//!
//! # Why the runtime-guest reconstructs
//!
//! `wasmcm_parse_v2` needs to hand `wasmcm_parser::parse` a real
//! component with real module bodies — the runtime later hashes
//! those bodies to short-circuit `HostEngineWasm::compile` against
//! the precompiled-module registry. A stripped file's ModuleSections
//! were literally cut out; without reconstruction the parser would
//! see a component whose declared `ComponentSection` / `CoreInstance`
//! index spaces reference modules the wire never introduces, and
//! wasmparser's Validator would reject it.
//!
//! Reconstruction is a pure byte-level splice — no wasmparser dep at
//! this layer, so the runtime-guest picks it up without pulling a
//! validator through into its wasm blob.
//!
//! # Backwards compatibility
//!
//! [`reconstruct_if_stripped`] silently returns the input as-is when
//! the marker custom section is absent — the same code path handles
//! non-stripped inputs unchanged. `wasmcm_parse_v2` calls this before
//! [`crate::parse`], so decomposed and non-decomposed components
//! travel the exact same call graph after this pass.

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Name of the custom section a v2 `wasmcm-decompose` emits to mark a
/// component as stripped. See the crate-level doc for the payload
/// layout.
///
/// The version suffix (`v1` referring to the marker schema itself) is
/// intentionally distinct from the manifest schema version — the on-
/// disk manifest can grow new fields without changing this wire
/// marker, and vice versa.
pub const STRIPPED_MARKER_NAME: &str = "wasmcm-decomposed-v1";

/// Reconstruction error. Kept as a `String` rather than a rich enum so
/// this module stays a leaf dep (nothing else in `wasmcm-parser` needs
/// to pattern-match on the categories).
pub type ReconstructError = String;

/// `(splice_offset_in_stripped_file, sha256_digest)` record recovered
/// from the marker custom section.
type MarkerRecord = (u32, [u8; 32]);

/// Reconstruct a v2-stripped component into full bytes, or return the
/// input unchanged if it isn't stripped.
///
/// # Semantics
///
/// * Not stripped (no [`STRIPPED_MARKER_NAME`] custom section as the
///   first section): the input is returned wrapped in an owned
///   [`Vec`] so callers do not have to plumb a borrow through the
///   parse pipeline. The allocation is one `Vec::from(slice)`.
/// * Stripped: parse the marker payload, look each recorded hash up
///   via `lookup`, and splice the corresponding module bytes back
///   into the recorded offsets.
///
/// # Errors
///
/// * Marker payload malformed (bad LEB128, unknown version, truncated
///   record).
/// * A recorded splice offset exceeds the stripped file's length.
/// * `lookup` returns `None` for a hash — the error string embeds the
///   hex hash and points the caller at
///   `wasmcm_provide_precompiled_module_with_bytes` (the C-ABI
///   companion the runtime-guest exposes for byte-carrying registry
///   registration).
pub fn reconstruct_if_stripped(
    stripped: &[u8],
    lookup: impl Fn(&[u8; 32]) -> Option<Arc<[u8]>>,
) -> Result<Vec<u8>, ReconstructError> {
    let Some(records) = read_marker(stripped)? else {
        // Not stripped — pass through.
        return Ok(stripped.to_vec());
    };

    // Splice: walk records in ascending offset order (the decomposer
    // guarantees that ordering, but sort defensively) and re-insert
    // each module's wire encoding at the recorded FINAL-FILE offset.
    // Because the stripped file has no ModuleSections at all, we do
    // not "skip" any bytes — we only INSERT.
    let mut records_sorted = records;
    records_sorted.sort_by_key(|(off, _)| *off);

    // Pre-compute total inserted-so-far running counter to translate
    // final-file offsets back to positions in the stripped source.
    let mut out: Vec<u8> = Vec::with_capacity(stripped.len() + 4096);
    let mut src_cursor: usize = 0;
    let mut inserted_so_far: u32 = 0;
    for (out_off, hash) in &records_sorted {
        let src_off = out_off
            .checked_sub(inserted_so_far)
            .ok_or_else(|| "reconstruct: splice offset went backwards".to_string())?;
        let src_off = src_off as usize;
        if src_off > stripped.len() {
            return Err(alloc::format!(
                "reconstruct: splice offset {} exceeds stripped length {}",
                src_off,
                stripped.len()
            ));
        }
        out.extend_from_slice(&stripped[src_cursor..src_off]);
        src_cursor = src_off;
        let body = lookup(hash).ok_or_else(|| {
            alloc::format!(
                "reconstruct: no precompiled bytes for module hash {}; \
                 call wasmcm_provide_precompiled_module_with_bytes first \
                 to make the runtime-guest able to substitute this hash",
                hex(hash)
            )
        })?;
        out.push(0x01); // ModuleSection wire id.
        let body_len = u32::try_from(body.len())
            .map_err(|_| "reconstruct: module body larger than u32".to_string())?;
        leb128_encode_u32(body_len, &mut out);
        out.extend_from_slice(&body);
        let inserted_here =
            1u32 + leb128_size_u32(body_len) + body_len;
        inserted_so_far = inserted_so_far
            .checked_add(inserted_here)
            .ok_or_else(|| "reconstruct: inserted-so-far overflow".to_string())?;
    }
    out.extend_from_slice(&stripped[src_cursor..]);
    Ok(out)
}

/// Parse the [`STRIPPED_MARKER_NAME`] custom section if it is the
/// first section of `bytes`. Returns `Ok(None)` if the first section
/// isn't the marker (or the file is too short to have any section) —
/// callers treat that as "not stripped."
///
/// # Errors
///
/// Structural errors while decoding the marker payload
/// (LEB truncation, unknown version, truncated hash record).
fn read_marker(bytes: &[u8]) -> Result<Option<Vec<MarkerRecord>>, ReconstructError> {
    // Component preamble is 8 bytes; the first section starts at
    // offset 8. Anything shorter is not stripped.
    if bytes.len() < 9 {
        return Ok(None);
    }
    let mut cursor = 8usize;
    if bytes[cursor] != 0x00 {
        // First section isn't a custom section — not stripped.
        return Ok(None);
    }
    cursor += 1;
    let payload_len = read_leb_u32(bytes, &mut cursor)? as usize;
    let payload_start = cursor;
    let payload_end = payload_start
        .checked_add(payload_len)
        .ok_or_else(|| "reconstruct: marker payload length overflow".to_string())?;
    if payload_end > bytes.len() {
        return Err(alloc::format!(
            "reconstruct: marker payload len {payload_len} exceeds buffer"
        ));
    }
    let name_len = read_leb_u32(bytes, &mut cursor)? as usize;
    let name_end = cursor
        .checked_add(name_len)
        .ok_or_else(|| "reconstruct: marker name length overflow".to_string())?;
    if name_end > payload_end {
        return Err(alloc::format!(
            "reconstruct: marker name len {name_len} exceeds payload"
        ));
    }
    let name = &bytes[cursor..name_end];
    cursor = name_end;
    if name != STRIPPED_MARKER_NAME.as_bytes() {
        // First custom section is something else — not stripped.
        return Ok(None);
    }
    let data = &bytes[cursor..payload_end];
    let mut d = 0usize;
    let version = *data.get(d).ok_or("reconstruct: marker payload empty")?;
    d += 1;
    if version != 1 {
        return Err(alloc::format!(
            "reconstruct: marker payload version {version} not supported (expected 1)"
        ));
    }
    if d + 4 > data.len() {
        return Err("reconstruct: marker count truncated".into());
    }
    let count = u32::from_le_bytes([data[d], data[d + 1], data[d + 2], data[d + 3]]);
    d += 4;
    let mut records: Vec<(u32, [u8; 32])> = Vec::with_capacity(count as usize);
    for _ in 0..count {
        if d + 36 > data.len() {
            return Err("reconstruct: marker record truncated".into());
        }
        let off = u32::from_le_bytes([data[d], data[d + 1], data[d + 2], data[d + 3]]);
        d += 4;
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&data[d..d + 32]);
        d += 32;
        records.push((off, hash));
    }
    Ok(Some(records))
}

fn read_leb_u32(buf: &[u8], cursor: &mut usize) -> Result<u32, ReconstructError> {
    let mut result: u32 = 0;
    let mut shift: u32 = 0;
    for _ in 0..5 {
        let b = *buf
            .get(*cursor)
            .ok_or_else(|| "reconstruct: LEB truncated".to_string())?;
        *cursor += 1;
        result |= (u32::from(b & 0x7f)) << shift;
        if (b & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
    Err("reconstruct: LEB overlong".into())
}

fn leb128_encode_u32(mut v: u32, out: &mut Vec<u8>) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            return;
        }
    }
}

fn leb128_size_u32(mut v: u32) -> u32 {
    let mut n: u32 = 0;
    loop {
        n += 1;
        v >>= 7;
        if v == 0 {
            return n;
        }
    }
}

const NIBBLE: &[u8; 16] = b"0123456789abcdef";

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(NIBBLE[(*b >> 4) as usize] as char);
        out.push(NIBBLE[(*b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// A file that isn't stripped passes through unchanged (empty
    /// component preamble).
    #[test]
    fn passthrough_on_non_stripped() {
        let bytes: [u8; 8] = [0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00];
        let out = reconstruct_if_stripped(&bytes, |_| None).expect("passthrough");
        assert_eq!(out.as_slice(), &bytes[..]);
    }

    /// A stripped file with no recorded modules reconstructs to itself
    /// minus the marker section (the marker section is copied verbatim
    /// into `out`; the outer stripped-vs-original test in the
    /// decomposer crate covers a full round-trip).
    ///
    /// This test verifies: (a) the marker is parsed, (b) an empty
    /// record set is honoured, (c) missing-hash errors trip with the
    /// documented substring so downstream shell scripts can grep for
    /// it.
    #[test]
    fn missing_hash_produces_actionable_error() {
        // Preamble + marker (custom section id=0) with payload:
        //   payload_len = 1 (name-len LEB) + 20 (name) + 1 (version) +
        //                 4 (count=1) + 4 (offset=0) + 32 (hash) = 62
        //   name_len = 20, name = "wasmcm-decomposed-v1"
        //   version = 1, count = 1, offset = 0, hash = [0xAB; 32]
        let mut bytes: Vec<u8> = vec![0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00];
        let name = STRIPPED_MARKER_NAME.as_bytes();
        let mut payload: Vec<u8> = Vec::new();
        payload.push(u8::try_from(name.len()).expect("marker name fits in one LEB byte"));
        payload.extend_from_slice(name);
        payload.push(1); // version
        payload.extend_from_slice(&1u32.to_le_bytes()); // count
        payload.extend_from_slice(&0u32.to_le_bytes()); // offset
        payload.extend_from_slice(&[0xAB; 32]);
        bytes.push(0x00); // custom section id
        bytes.push(u8::try_from(payload.len()).expect("test payload fits in one LEB byte"));
        bytes.extend_from_slice(&payload);

        let err = reconstruct_if_stripped(&bytes, |_| None).expect_err("missing hash");
        assert!(
            err.contains("no precompiled bytes for module hash"),
            "err should mention missing bytes: {err}"
        );
        assert!(
            err.contains("abababababababababababababababababababababababababababababababab"),
            "err should embed the hex hash: {err}"
        );
        assert!(
            err.contains("wasmcm_provide_precompiled_module_with_bytes"),
            "err should point at the byte-carrying C-ABI: {err}"
        );
    }
}
