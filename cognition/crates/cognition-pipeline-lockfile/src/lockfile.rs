//! [`Lockfile`] — the top-level record.

use crate::entries::{AdapterPin, ComponentPin};
use cognition_pipeline_canonical::{canonicalize, decode, digest, digest_hex, CanonicalError};
use serde::{Deserialize, Serialize};

/// Failure modes for lockfile serialize / deserialize.
#[derive(Debug)]
#[non_exhaustive]
pub enum LockfileError {
    /// Canonical encoding of the lockfile failed.
    Serialize(CanonicalError),
    /// Decoding bytes back to a Lockfile failed.
    Decode(CanonicalError),
}

impl core::fmt::Display for LockfileError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            LockfileError::Serialize(e) => write!(f, "lockfile serialize failed: {e}"),
            LockfileError::Decode(e) => write!(f, "lockfile decode failed: {e}"),
        }
    }
}

impl std::error::Error for LockfileError {}

/// The lockfile record.
///
/// A lockfile with the same `pipeline_digest` + `component_pins`
/// + `adapter_pins` sets produces byte-identical canonical
/// bytes; two builds that agree on decisions produce identical
/// lockfile digests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lockfile {
    /// Lockfile format version — always `"1"` for this slice.
    pub version: String,
    /// The pipeline this lockfile pins, by
    /// [`PipelineIdentity`](cognition_pipeline_canonical::PipelineIdentity)
    /// hex id.
    pub pipeline_digest: String,
    /// One [`ComponentPin`] per node in the source graph.
    /// Ordered by insertion (stable across resolver runs); the
    /// canonical CBOR encoder does not reorder array entries,
    /// so authors can control the display order.
    pub component_pins: Vec<ComponentPin>,
    /// One [`AdapterPin`] per adapter chain the resolver
    /// materialized.  Empty when no Adaptable edge required
    /// bridging.
    pub adapter_pins: Vec<AdapterPin>,
}

impl Lockfile {
    /// Build an empty lockfile pinned to a pipeline digest.
    /// Callers push [`ComponentPin`] + [`AdapterPin`] entries as
    /// the resolver's decisions land.
    pub fn new(pipeline_digest: impl Into<String>) -> Self {
        Self {
            version: "1".into(),
            pipeline_digest: pipeline_digest.into(),
            component_pins: Vec::new(),
            adapter_pins: Vec::new(),
        }
    }

    /// Push a component pin.
    pub fn pin_component(&mut self, pin: ComponentPin) {
        self.component_pins.push(pin);
    }

    /// Push an adapter pin.
    pub fn pin_adapter(&mut self, pin: AdapterPin) {
        self.adapter_pins.push(pin);
    }

    /// Canonical CBOR bytes for this lockfile.
    pub fn canonicalize(&self) -> Result<Vec<u8>, LockfileError> {
        canonicalize(self).map_err(LockfileError::Serialize)
    }

    /// SHA-256 digest of the canonical bytes.
    pub fn digest(&self) -> Result<[u8; 32], LockfileError> {
        Ok(digest(&self.canonicalize()?))
    }

    /// Hex-encoded digest — the standard 64-char lowercase form.
    pub fn digest_hex(&self) -> Result<String, LockfileError> {
        Ok(digest_hex(&self.digest()?))
    }

    /// Round-trip: canonicalize + decode back into a Lockfile
    /// value.  Verifies the shape survives serde.
    pub fn from_canonical_bytes(bytes: &[u8]) -> Result<Self, LockfileError> {
        decode(bytes).map_err(LockfileError::Decode)
    }

    /// How many component pins in this lockfile.
    pub fn component_count(&self) -> usize {
        self.component_pins.len()
    }

    /// How many adapter pins in this lockfile.
    pub fn adapter_count(&self) -> usize {
        self.adapter_pins.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn simple_lockfile() -> Lockfile {
        let mut l = Lockfile::new("sha256:aaaa");
        l.pin_component(ComponentPin::new("src", "cognition:decode", "1.0.0", "sha256:bbbb"));
        l.pin_component(ComponentPin::new("dst", "cognition:sink", "1.0.0", "sha256:cccc"));
        l.pin_adapter(AdapterPin::new(
            "src", "out", "dst", "in",
            vec!["cognition:image-to-tensor".into()],
        ));
        l
    }

    #[test]
    fn empty_lockfile_has_no_pins() {
        let l = Lockfile::new("sha256:zeroes");
        assert_eq!(l.component_count(), 0);
        assert_eq!(l.adapter_count(), 0);
    }

    #[test]
    fn canonical_bytes_are_deterministic() {
        let l1 = simple_lockfile();
        let l2 = simple_lockfile();
        let b1 = l1.canonicalize().unwrap();
        let b2 = l2.canonicalize().unwrap();
        assert_eq!(b1, b2);
    }

    #[test]
    fn digest_is_stable() {
        let l = simple_lockfile();
        let d1 = l.digest().unwrap();
        let d2 = l.digest().unwrap();
        assert_eq!(d1, d2);
        assert_eq!(l.digest_hex().unwrap().len(), 64);
    }

    #[test]
    fn round_trip_via_canonical_bytes() {
        let l = simple_lockfile();
        let bytes = l.canonicalize().unwrap();
        let round_tripped = Lockfile::from_canonical_bytes(&bytes).unwrap();
        assert_eq!(l, round_tripped);
    }

    #[test]
    fn different_content_produces_different_digest() {
        let l1 = simple_lockfile();
        let mut l2 = simple_lockfile();
        l2.component_pins[0].digest = "sha256:different".into();
        assert_ne!(l1.digest().unwrap(), l2.digest().unwrap());
    }

    #[test]
    fn component_pin_order_survives_canonicalization() {
        // Two lockfiles with the same pins but reversed order
        // MUST produce different canonical bytes — arrays are
        // order-sensitive, not deduplicated by the encoder.
        let mut l1 = Lockfile::new("sha256:aaaa");
        l1.pin_component(ComponentPin::new("a", "c-a", "1", "d-a"));
        l1.pin_component(ComponentPin::new("b", "c-b", "1", "d-b"));

        let mut l2 = Lockfile::new("sha256:aaaa");
        l2.pin_component(ComponentPin::new("b", "c-b", "1", "d-b"));
        l2.pin_component(ComponentPin::new("a", "c-a", "1", "d-a"));

        assert_ne!(l1.digest().unwrap(), l2.digest().unwrap());
    }

    #[test]
    fn pipeline_digest_participates_in_lockfile_digest() {
        let mut l1 = simple_lockfile();
        l1.pipeline_digest = "sha256:one".into();
        let mut l2 = simple_lockfile();
        l2.pipeline_digest = "sha256:two".into();
        assert_ne!(l1.digest().unwrap(), l2.digest().unwrap());
    }
}
