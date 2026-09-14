//! FortuneCookie `.fc` envelope parsing and canonical serialisation.
//!
//! Normative reference: FC-0002 (Artifact Format).
//!
//! The envelope is a 5-byte header followed by a canonical CBOR sequence
//! of exactly two items:
//!
//! 1. A `COSE_Sign_Tagged` structure (CBOR tag 98) whose payload is the
//!    canonical CBOR encoding of the manifest.
//! 2. A CBOR map from component identity (32-byte SHA-256 digest) to
//!    component bytes.
//!
//! This crate deliberately does not decode inside the COSE structure —
//! signature verification lives in `fc-signature`. It exposes the raw
//! COSE bytes so upstream crates can hand them to `coset` or an
//! equivalent library.

#![deny(missing_docs)]

use std::collections::BTreeMap;
use std::io::Cursor;

use sha2::{Digest, Sha256};
use thiserror::Error;

/// The 4-byte artifact magic: `0x00 'f' 'c' 0x01`. Bytes 0..3 of a
/// well-formed `.fc` envelope.
pub const MAGIC: [u8; 4] = [0x00, 0x66, 0x63, 0x01];

/// Envelope version defined by FC-0002 at draft 0.1.
pub const ENVELOPE_VERSION_1: u8 = 0x01;

/// Fixed length of the envelope header, in bytes. 4-byte magic +
/// 1-byte envelope-version.
pub const HEADER_LEN: usize = 5;

/// Length of a component identity, in bytes (SHA-256 digest).
pub const COMPONENT_ID_LEN: usize = 32;

/// The CBOR tag reserved for `COSE_Sign_Tagged` per RFC 9052 §4.1.
///
/// A `.fc` envelope's first CBOR item is a `COSE_Sign` structure
/// prefixed with this tag (major type 6, tag number 98). Exposed as a
/// canonical, workspace-wide source of the number so wire-schema smoke
/// tests and external tooling do not each re-pin their own copy.
pub const COSE_SIGN_TAG: u64 = 98;

/// A parsed FortuneCookie envelope.
///
/// The COSE bytes are retained verbatim so callers can hand them to a
/// COSE library without re-encoding. The component bag is a
/// content-addressed map from 32-byte SHA-256 digests to raw
/// WebAssembly Component bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct Envelope {
    /// The envelope-version byte (byte 4 of the header on disk).
    pub version: u8,
    /// The raw bytes of the `COSE_Sign_Tagged` CBOR item, including
    /// the outer tag prefix.
    pub cose_sign_bytes: Vec<u8>,
    /// Content-addressed embedded components. Keys are 32-byte SHA-256
    /// digests; values are raw component bytes.
    pub component_bag: BTreeMap<Vec<u8>, Vec<u8>>,
}

impl std::fmt::Debug for Envelope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Envelope")
            .field("version", &self.version)
            .field(
                "cose_sign_bytes",
                &format!("<{} bytes>", self.cose_sign_bytes.len()),
            )
            .field(
                "component_bag",
                &format!("<{} entries>", self.component_bag.len()),
            )
            .finish()
    }
}

/// Errors surfaced while parsing or serialising an envelope.
#[derive(Debug, Error)]
pub enum ArtifactError {
    /// The header was truncated or missing entirely.
    #[error("envelope header truncated (need {HEADER_LEN} bytes, got {0})")]
    HeaderTruncated(usize),

    /// The magic bytes did not match [`MAGIC`].
    #[error("bad magic: expected {expected:02x?}, got {actual:02x?}")]
    BadMagic {
        /// The magic this crate expects.
        expected: [u8; 4],
        /// The magic actually observed.
        actual: [u8; 4],
    },

    /// The envelope-version byte is unrecognised.
    #[error("unsupported envelope version: 0x{0:02x}")]
    UnsupportedEnvelopeVersion(u8),

    /// The COSE_Sign_Tagged item was missing its `98` tag prefix.
    #[error("expected COSE_Sign_Tagged (CBOR tag 98) as first envelope item")]
    MissingCoseTag,

    /// The component bag was not a CBOR map.
    #[error("expected component bag as second envelope item")]
    BadComponentBag,

    /// A component-bag key was not a 32-byte SHA-256 digest.
    #[error("component-bag key must be {COMPONENT_ID_LEN} bytes, got {0}")]
    BadComponentId(usize),

    /// A component-bag entry's bytes did not hash to its declared
    /// component-id.
    #[error("component-bag entry integrity mismatch for id {}", hex(.0))]
    IntegrityMismatch(Vec<u8>),

    /// The envelope contained trailing bytes past the second CBOR item.
    #[error("trailing bytes after second envelope item ({0} bytes)")]
    TrailingBytes(usize),

    /// The first item was not a COSE_Sign structure (it was a
    /// different CBOR type).
    #[error("first envelope item was not a CBOR-tagged item")]
    FirstItemNotTagged,

    /// Underlying CBOR decode error.
    #[error("CBOR decode: {0}")]
    CborDecode(#[from] ciborium::de::Error<std::io::Error>),

    /// Underlying CBOR encode error.
    #[error("CBOR encode: {0}")]
    CborEncode(#[from] ciborium::ser::Error<std::io::Error>),
}

/// Compute the COSE `external_aad` for an envelope of the given
/// version. Per FC-0002 § External AAD, this is the full 5-byte
/// header (4-byte magic + 1-byte envelope-version).
///
/// # Examples
///
/// ```
/// use fc_artifact::{external_aad, ENVELOPE_VERSION_1};
/// assert_eq!(external_aad(ENVELOPE_VERSION_1), [0x00, 0x66, 0x63, 0x01, 0x01]);
/// ```
pub fn external_aad(envelope_version: u8) -> [u8; HEADER_LEN] {
    [MAGIC[0], MAGIC[1], MAGIC[2], MAGIC[3], envelope_version]
}

/// Compute a component-id (SHA-256 digest) for raw component bytes.
///
/// # Examples
///
/// ```
/// let id = fc_artifact::component_id(b"hello");
/// assert_eq!(id.len(), 32);
/// ```
pub fn component_id(bytes: &[u8]) -> [u8; COMPONENT_ID_LEN] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

impl Envelope {
    /// Parse a `.fc` envelope from raw bytes.
    ///
    /// This does **not** verify signatures — it only frames the
    /// envelope. Signature verification is FC-0006's job (crate
    /// `fc-signature`).
    ///
    /// Every component-bag entry is checked against its declared
    /// content-id; a mismatch is [`ArtifactError::IntegrityMismatch`].
    pub fn parse(bytes: &[u8]) -> Result<Self, ArtifactError> {
        if bytes.len() < HEADER_LEN {
            return Err(ArtifactError::HeaderTruncated(bytes.len()));
        }

        let (magic_bytes, rest) = bytes.split_at(4);
        let magic: [u8; 4] = magic_bytes.try_into().expect("split_at gave 4 bytes");
        if magic != MAGIC {
            return Err(ArtifactError::BadMagic {
                expected: MAGIC,
                actual: magic,
            });
        }

        let version = rest[0];
        if version != ENVELOPE_VERSION_1 {
            return Err(ArtifactError::UnsupportedEnvelopeVersion(version));
        }
        let cbor = &rest[1..];

        // Read the first CBOR item, tracking how many bytes it
        // consumed so we can slice out its raw representation.
        let mut cursor = Cursor::new(cbor);
        let first_start = cursor.position() as usize;
        let first_value: ciborium::Value = ciborium::de::from_reader(&mut cursor)?;
        let first_end = cursor.position() as usize;

        // The first item MUST be a CBOR tag with number 98
        // (COSE_Sign_Tagged).
        match &first_value {
            ciborium::Value::Tag(tag, _) if *tag == COSE_SIGN_TAG => {}
            ciborium::Value::Tag(_, _) => return Err(ArtifactError::MissingCoseTag),
            _ => return Err(ArtifactError::FirstItemNotTagged),
        }
        let cose_sign_bytes = cbor[first_start..first_end].to_vec();

        // Second item: component bag.
        let second_value: ciborium::Value = ciborium::de::from_reader(&mut cursor)?;
        let second_end = cursor.position() as usize;

        let entries = match second_value {
            ciborium::Value::Map(entries) => entries,
            _ => return Err(ArtifactError::BadComponentBag),
        };

        let mut component_bag = BTreeMap::new();
        for (k, v) in entries {
            let key_bytes = match k {
                ciborium::Value::Bytes(b) => b,
                _ => return Err(ArtifactError::BadComponentBag),
            };
            if key_bytes.len() != COMPONENT_ID_LEN {
                return Err(ArtifactError::BadComponentId(key_bytes.len()));
            }
            let value_bytes = match v {
                ciborium::Value::Bytes(b) => b,
                _ => return Err(ArtifactError::BadComponentBag),
            };
            let expected = component_id(&value_bytes);
            if expected.as_slice() != key_bytes.as_slice() {
                return Err(ArtifactError::IntegrityMismatch(key_bytes));
            }
            component_bag.insert(key_bytes, value_bytes);
        }

        if second_end < cbor.len() {
            return Err(ArtifactError::TrailingBytes(cbor.len() - second_end));
        }

        Ok(Self {
            version,
            cose_sign_bytes,
            component_bag,
        })
    }

    /// Serialise the envelope to canonical bytes.
    ///
    /// The 5-byte header is emitted first, then the COSE_Sign bytes
    /// verbatim, then the canonically-encoded component bag.
    ///
    /// Because component-bag keys are fixed-length 32-byte digests,
    /// byte-lexicographic order (the `BTreeMap` insertion invariant)
    /// coincides with canonical CBOR key ordering.
    pub fn write(&self) -> Result<Vec<u8>, ArtifactError> {
        let mut out = Vec::with_capacity(HEADER_LEN + self.cose_sign_bytes.len() + 128);
        out.extend_from_slice(&MAGIC);
        out.push(self.version);
        out.extend_from_slice(&self.cose_sign_bytes);

        // Emit the component bag as a canonical CBOR map. BTreeMap's
        // ordering satisfies canonical byte-order for equal-length
        // byte keys.
        let map_value = ciborium::Value::Map(
            self.component_bag
                .iter()
                .map(|(k, v)| {
                    (
                        ciborium::Value::Bytes(k.clone()),
                        ciborium::Value::Bytes(v.clone()),
                    )
                })
                .collect(),
        );
        ciborium::ser::into_writer(&map_value, &mut out)?;
        Ok(out)
    }

    /// The COSE `external_aad` bytes for this envelope's version.
    pub fn external_aad(&self) -> [u8; HEADER_LEN] {
        external_aad(self.version)
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_aad_pins_five_bytes_for_v1() {
        // FC-0002 § External AAD: h'0066636301' for envelope v1.
        assert_eq!(external_aad(0x01), [0x00, 0x66, 0x63, 0x01, 0x01]);
    }

    #[test]
    fn magic_and_lengths_are_normative() {
        assert_eq!(MAGIC, [0x00, 0x66, 0x63, 0x01]);
        assert_eq!(HEADER_LEN, 5);
        assert_eq!(COMPONENT_ID_LEN, 32);
    }

    #[test]
    fn header_truncated() {
        assert!(matches!(
            Envelope::parse(b""),
            Err(ArtifactError::HeaderTruncated(0))
        ));
        assert!(matches!(
            Envelope::parse(&[0x00, 0x66, 0x63, 0x01]),
            Err(ArtifactError::HeaderTruncated(4))
        ));
    }

    #[test]
    fn bad_magic_detected() {
        let mut bad = vec![0xff, 0xff, 0xff, 0xff, 0x01];
        bad.extend_from_slice(&[0xd8, 0x62, 0xa0]); // tag(98) empty array — invalid COSE but past framing
        assert!(matches!(
            Envelope::parse(&bad),
            Err(ArtifactError::BadMagic { .. })
        ));
    }

    #[test]
    fn unsupported_version_detected() {
        let mut bad = vec![0x00, 0x66, 0x63, 0x01, 0x02];
        bad.extend_from_slice(&[0xd8, 0x62, 0xa0]);
        assert!(matches!(
            Envelope::parse(&bad),
            Err(ArtifactError::UnsupportedEnvelopeVersion(0x02))
        ));
    }

    fn synthetic_cose_bytes() -> Vec<u8> {
        // Not a real COSE_Sign — just a CBOR-tagged item (tag 98)
        // wrapping an empty array. Enough to satisfy framing.
        // Bytes: 0xd8 0x62 (tag 98) 0x80 (empty array)
        vec![0xd8, 0x62, 0x80]
    }

    fn envelope_bytes_with(cose: &[u8], components: &BTreeMap<Vec<u8>, Vec<u8>>) -> Vec<u8> {
        let mut out = vec![0x00, 0x66, 0x63, 0x01, 0x01];
        out.extend_from_slice(cose);
        let map_value = ciborium::Value::Map(
            components
                .iter()
                .map(|(k, v)| {
                    (
                        ciborium::Value::Bytes(k.clone()),
                        ciborium::Value::Bytes(v.clone()),
                    )
                })
                .collect(),
        );
        ciborium::ser::into_writer(&map_value, &mut out).unwrap();
        out
    }

    #[test]
    fn empty_component_bag_roundtrip() {
        let cose = synthetic_cose_bytes();
        let bag = BTreeMap::new();
        let bytes = envelope_bytes_with(&cose, &bag);

        let env = Envelope::parse(&bytes).expect("parse");
        assert_eq!(env.version, 0x01);
        assert_eq!(env.cose_sign_bytes, cose);
        assert!(env.component_bag.is_empty());

        let round = env.write().expect("write");
        assert_eq!(round, bytes);
    }

    #[test]
    fn populated_component_bag_roundtrip() {
        let cose = synthetic_cose_bytes();
        let mut bag = BTreeMap::new();
        for payload in [b"component-A".as_ref(), b"component-B", b"component-CCC"] {
            let id = component_id(payload).to_vec();
            bag.insert(id, payload.to_vec());
        }
        let bytes = envelope_bytes_with(&cose, &bag);

        let env = Envelope::parse(&bytes).expect("parse");
        assert_eq!(env.component_bag.len(), 3);
        for (id, payload) in &env.component_bag {
            assert_eq!(component_id(payload).as_slice(), id.as_slice());
        }

        let round = env.write().expect("write");
        assert_eq!(round, bytes);
    }

    #[test]
    fn integrity_mismatch_is_caught() {
        let cose = synthetic_cose_bytes();
        // Bag key is wrong: hash of "A" but bytes are "B".
        let id = component_id(b"A").to_vec();
        let mut bag = BTreeMap::new();
        bag.insert(id, b"B".to_vec());
        let bytes = envelope_bytes_with(&cose, &bag);

        assert!(matches!(
            Envelope::parse(&bytes),
            Err(ArtifactError::IntegrityMismatch(_))
        ));
    }

    #[test]
    fn bad_component_id_length_rejected() {
        let cose = synthetic_cose_bytes();
        let mut bag = BTreeMap::new();
        bag.insert(vec![0x00; 16], b"payload".to_vec()); // 16-byte key
        let bytes = envelope_bytes_with(&cose, &bag);

        assert!(matches!(
            Envelope::parse(&bytes),
            Err(ArtifactError::BadComponentId(16))
        ));
    }

    #[test]
    fn missing_cose_tag_rejected() {
        // First item is an untagged array, not a tag.
        let mut bytes = vec![0x00, 0x66, 0x63, 0x01, 0x01];
        bytes.extend_from_slice(&[0x80]); // empty array (no tag)
        bytes.extend_from_slice(&[0xa0]); // empty map for component bag
        assert!(matches!(
            Envelope::parse(&bytes),
            Err(ArtifactError::FirstItemNotTagged)
        ));
    }

    #[test]
    fn wrong_cose_tag_rejected() {
        // Tag 42 instead of 98.
        let mut bytes = vec![0x00, 0x66, 0x63, 0x01, 0x01];
        bytes.extend_from_slice(&[0xd8, 0x2a, 0x80]); // tag(42) empty array
        bytes.extend_from_slice(&[0xa0]);
        assert!(matches!(
            Envelope::parse(&bytes),
            Err(ArtifactError::MissingCoseTag)
        ));
    }

    #[test]
    fn trailing_bytes_rejected() {
        let cose = synthetic_cose_bytes();
        let bag: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
        let mut bytes = envelope_bytes_with(&cose, &bag);
        bytes.push(0xff); // trailing garbage
        assert!(matches!(
            Envelope::parse(&bytes),
            Err(ArtifactError::TrailingBytes(1))
        ));
    }
}
