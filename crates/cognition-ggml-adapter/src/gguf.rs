//! Minimal GGUF acceptance check.
//!
//! Full GGUF parsing (metadata KV walk, tensor descriptor scan,
//! architecture inference) is future work — see queue #6 of the
//! semantic-model framework, which owns the "canonical model
//! manifest" surface. For Phase 1 the adapter needs just enough
//! to REJECT non-GGUF artifacts at load() with a clear error
//! rather than passing garbage through to the backend.
//!
//! GGUF magic layout (from ggerganov/ggml GGUFv3 spec):
//! ```text
//! offset 0..4   : ASCII "GGUF"     (magic)
//! offset 4..8   : u32 LE           (format version)
//! offset 8..16  : u64 LE           (tensor count)
//! offset 16..24 : u64 LE           (metadata KV count)
//! offset 24..   : metadata KVs + tensor descriptors + tensor data
//! ```
//!
//! Backends that want richer parsing walk the artifact
//! themselves; this crate just decides "is this a GGUF at all
//! and can we tell the caller the version".

use crate::error::AdapterError;

pub const GGUF_MAGIC: &[u8; 4] = b"GGUF";

/// The minimal GGUF fixed-header the adapter needs to accept
/// an artifact.
///
/// Includes only fields required for a "is this a valid GGUF?"
/// decision and for surfacing a useful backend-loader message.
/// A backend that needs full parsing walks from `HEADER_SIZE`
/// onward using the tensor / metadata counts here.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct GgufHeader {
    pub version: u32,
    pub tensor_count: u64,
    pub metadata_kv_count: u64,
}

/// Fixed-header byte length; the metadata KVs and tensor
/// descriptors follow.
pub const HEADER_SIZE: usize = 24;

/// Minimum GGUF version this adapter accepts. GGUF v1 / v2 are
/// legacy; llama.cpp itself has moved to v3. Rejecting < 3
/// early avoids surprising the backend.
pub const MIN_ACCEPTED_VERSION: u32 = 3;

impl GgufHeader {
    /// Parse the fixed header off the front of `artifact`.
    ///
    /// Fails with [`AdapterError::NotGguf`] if the magic is
    /// wrong, [`AdapterError::TruncatedGguf`] if the artifact
    /// is shorter than [`HEADER_SIZE`], and
    /// [`AdapterError::UnsupportedGgufVersion`] if the version
    /// field is below [`MIN_ACCEPTED_VERSION`].
    pub fn parse(artifact: &[u8]) -> Result<Self, AdapterError> {
        if artifact.len() < HEADER_SIZE {
            return Err(AdapterError::TruncatedGguf {
                got: artifact.len(),
            });
        }
        if &artifact[0..4] != GGUF_MAGIC {
            return Err(AdapterError::NotGguf);
        }
        let version = u32::from_le_bytes(artifact[4..8].try_into().unwrap());
        if version < MIN_ACCEPTED_VERSION {
            return Err(AdapterError::UnsupportedGgufVersion {
                got: version,
                minimum: MIN_ACCEPTED_VERSION,
            });
        }
        let tensor_count = u64::from_le_bytes(artifact[8..16].try_into().unwrap());
        let metadata_kv_count = u64::from_le_bytes(artifact[16..24].try_into().unwrap());
        Ok(Self {
            version,
            tensor_count,
            metadata_kv_count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a synthetic GGUF fixed header. Tests use this to
    /// exercise the parser without shipping real .gguf fixtures.
    fn synthetic_header(version: u32, tensors: u64, kvs: u64) -> Vec<u8> {
        let mut buf = Vec::with_capacity(HEADER_SIZE);
        buf.extend_from_slice(GGUF_MAGIC);
        buf.extend_from_slice(&version.to_le_bytes());
        buf.extend_from_slice(&tensors.to_le_bytes());
        buf.extend_from_slice(&kvs.to_le_bytes());
        buf
    }

    #[test]
    fn accepts_v3_header() {
        let bytes = synthetic_header(3, 42, 17);
        let hdr = GgufHeader::parse(&bytes).unwrap();
        assert_eq!(hdr.version, 3);
        assert_eq!(hdr.tensor_count, 42);
        assert_eq!(hdr.metadata_kv_count, 17);
    }

    #[test]
    fn rejects_wrong_magic() {
        let mut bytes = synthetic_header(3, 0, 0);
        bytes[0] = b'X';
        assert_eq!(GgufHeader::parse(&bytes), Err(AdapterError::NotGguf));
    }

    #[test]
    fn rejects_short_artifact() {
        let bytes = b"GGUF"; // only the magic
        match GgufHeader::parse(bytes).unwrap_err() {
            AdapterError::TruncatedGguf { got } => assert_eq!(got, 4),
            other => panic!("unexpected err: {other:?}"),
        }
    }

    #[test]
    fn rejects_pre_v3_version() {
        let bytes = synthetic_header(2, 1, 1);
        match GgufHeader::parse(&bytes).unwrap_err() {
            AdapterError::UnsupportedGgufVersion { got, minimum } => {
                assert_eq!(got, 2);
                assert_eq!(minimum, MIN_ACCEPTED_VERSION);
            }
            other => panic!("unexpected err: {other:?}"),
        }
    }

    #[test]
    fn accepts_future_versions_optimistically() {
        // GGUF is forward-additive; a v4 header should parse the
        // same fixed layout. Backends that don't support v4 can
        // reject at their own layer.
        let bytes = synthetic_header(4, 1, 1);
        assert!(GgufHeader::parse(&bytes).is_ok());
    }

    #[test]
    fn little_endian_parsing_matches_spec() {
        // Explicit endianness guard — GGUF is LE by spec, and
        // this codebase runs on both LE hosts and eventually
        // wasm targets (also LE), so the guard is a sanity check
        // rather than a portability worry — but a regression
        // here would be very hard to notice otherwise.
        let mut bytes = Vec::from(GGUF_MAGIC.as_slice());
        bytes.extend_from_slice(&[0x03, 0x00, 0x00, 0x00]); // version 3
        bytes.extend_from_slice(&[
            0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
        ]); // tensor_count = 0x8877665544332211
        bytes.extend_from_slice(&[0; 8]); // kvs = 0
        let hdr = GgufHeader::parse(&bytes).unwrap();
        assert_eq!(hdr.tensor_count, 0x8877665544332211);
    }
}
