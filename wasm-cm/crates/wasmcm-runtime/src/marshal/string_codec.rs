//! Canonical-ABI string codec + realloc convenience.
//!
//! Extracted from `marshal/mod.rs` as the first of eight sibling
//! extractions splitting the ~7100-line marshalling module into
//! functional-layer files.  Pure mechanical move; boundary matches
//! the `// --- realloc convenience` / `// --- String encode / decode`
//! section headers already documented in the source.
//!
//! - `call_realloc` — wrap `engine.call(realloc_handle, [0,0,align,size])`
//!   into the standard 4-arg / 1-result CM convention.
//! - `encode_string` — component-side string → wire bytes, per
//!   `StringEncoding` (utf-8 / utf-16 / latin1+utf16-tagged).
//! - `decode_string` — inverse of `encode_string`; the `tagged`
//!   length is the wire-level tag word (UTF16_TAG bit for latin1
//!   distinction).
//!
//! Callers reach these via `crate::marshal::call_realloc` etc. —
//! `marshal/mod.rs` re-exports the three `pub(crate)` entries so the
//! 120+ external call sites stay unchanged.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use wasmcm_canonical::{CanonError, StringEncoding, CANON_ABI_MAX_STRING_BYTES, UTF16_TAG};
use wasmcm_host_api::{FuncHandle, HostEngine, Value};

use crate::RuntimeError;

// -----------------------------------------------------------------------------
// realloc convenience.
//
// The Canonical ABI's realloc convention is a 4-arg core func returning
// a single `i32`. Wrap `engine.call` in the `(orig_ptr, orig_size, align,
// new_size) -> new_ptr` shape the aggregate helpers expect.
// -----------------------------------------------------------------------------

/// Call the guest's `realloc` for a fresh allocation. `orig_ptr` and
/// `orig_size` are passed as zero to signal "new allocation" per the
/// CM Explainer / `CanonicalABI.md` `store_string_dynamic` convention.
pub(crate) fn call_realloc(
    engine: &mut impl HostEngine,
    realloc: FuncHandle,
    align: u32,
    size: u32,
) -> Result<u32, RuntimeError> {
    #[allow(clippy::cast_possible_wrap)]
    let args = [
        Value::I32(0),
        Value::I32(0),
        Value::I32(align as i32),
        Value::I32(size as i32),
    ];
    let results = engine.call(realloc, &args)?;
    match results.as_slice() {
        [Value::I32(ptr)] =>
        {
            #[allow(clippy::cast_sign_loss)]
            Ok(*ptr as u32)
        }
        other => Err(RuntimeError::Unsupported(format!(
            "realloc returned {} core values; expected exactly one i32",
            other.len()
        ))),
    }
}

// -----------------------------------------------------------------------------
// String encode / decode.
//
// The canonical crate's `encode_string` / `decode_bytes` are private to
// its `mem` module. Reimplement here so the runtime can drive the
// realloc / memory ops without going through the canonical crate's
// `mem: &mut [u8]` interface (which does not fit wasmtime's bulk
// `memory_read` / `memory_write` API).
// -----------------------------------------------------------------------------

pub(crate) fn encode_string(
    s: &str,
    encoding: StringEncoding,
) -> Result<(Vec<u8>, u32, u32), RuntimeError> {
    match encoding {
        StringEncoding::Utf8 => {
            let bytes = s.as_bytes();
            if bytes.len() as u64 > CANON_ABI_MAX_STRING_BYTES {
                return Err(RuntimeError::Unsupported(
                    "utf-8 string exceeds MAX_STRING_BYTES".into(),
                ));
            }
            #[allow(clippy::cast_possible_truncation)]
            let tagged = bytes.len() as u32;
            Ok((bytes.to_vec(), tagged, 1))
        }
        StringEncoding::Utf16 => {
            let units: Vec<u16> = s.encode_utf16().collect();
            let byte_len = units.len().saturating_mul(2);
            if byte_len as u64 > CANON_ABI_MAX_STRING_BYTES {
                return Err(RuntimeError::Unsupported(
                    "utf-16 string exceeds MAX_STRING_BYTES".into(),
                ));
            }
            let mut out = Vec::with_capacity(byte_len);
            for u in &units {
                out.extend_from_slice(&u.to_le_bytes());
            }
            #[allow(clippy::cast_possible_truncation)]
            let tagged = units.len() as u32;
            Ok((out, tagged, 2))
        }
        StringEncoding::Latin1Utf16 => {
            // Try latin-1 first: every code point must fit in a u8.
            if s.chars().all(|c| (c as u32) <= 0xFF) {
                let mut out = Vec::with_capacity(s.chars().count());
                for c in s.chars() {
                    #[allow(clippy::cast_possible_truncation)]
                    let b = c as u32 as u8;
                    out.push(b);
                }
                if out.len() as u64 > CANON_ABI_MAX_STRING_BYTES {
                    return Err(RuntimeError::Unsupported(
                        "latin-1 string exceeds MAX_STRING_BYTES".into(),
                    ));
                }
                #[allow(clippy::cast_possible_truncation)]
                let tagged = out.len() as u32;
                Ok((out, tagged, 1))
            } else {
                let units: Vec<u16> = s.encode_utf16().collect();
                let byte_len = units.len().saturating_mul(2);
                if byte_len as u64 > CANON_ABI_MAX_STRING_BYTES {
                    return Err(RuntimeError::Unsupported(
                        "utf-16 (latin1+utf16) string exceeds MAX_STRING_BYTES".into(),
                    ));
                }
                let mut out = Vec::with_capacity(byte_len);
                for u in &units {
                    out.extend_from_slice(&u.to_le_bytes());
                }
                #[allow(clippy::cast_possible_truncation)]
                let tagged = (units.len() as u32) | UTF16_TAG;
                Ok((out, tagged, 2))
            }
        }
    }
}

pub(crate) fn decode_string(
    bytes: &[u8],
    declared: StringEncoding,
    tagged: u32,
) -> Result<String, RuntimeError> {
    let effective = match declared {
        StringEncoding::Utf8 => StringEncoding::Utf8,
        StringEncoding::Utf16 => StringEncoding::Utf16,
        StringEncoding::Latin1Utf16 => {
            if tagged & UTF16_TAG == 0 {
                StringEncoding::Latin1Utf16
            } else {
                StringEncoding::Utf16
            }
        }
    };
    match effective {
        StringEncoding::Utf8 => core::str::from_utf8(bytes)
            .map(ToString::to_string)
            .map_err(|_| {
                RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "valid utf-8",
                    found: "invalid utf-8",
                })
            }),
        StringEncoding::Utf16 => {
            if !bytes.len().is_multiple_of(2) {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "even byte count for utf-16",
                    found: "odd byte count",
                }));
            }
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let mut out = String::with_capacity(units.len());
            for r in core::char::decode_utf16(units) {
                let c = r.map_err(|e| {
                    RuntimeError::Canonical(CanonError::InvalidChar(u32::from(
                        e.unpaired_surrogate(),
                    )))
                })?;
                out.push(c);
            }
            Ok(out)
        }
        StringEncoding::Latin1Utf16 => {
            // At this point `tagged` had the utf-16 bit clear, so bytes
            // are 1 code point per byte in ISO/Latin-1. Every byte
            // 0x00..=0xFF is a valid USV — surrogates start at 0xD800.
            let mut out = String::with_capacity(bytes.len());
            for &b in bytes {
                out.push(char::from(b));
            }
            Ok(out)
        }
    }
}
