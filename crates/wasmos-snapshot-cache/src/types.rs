//! On-disk snapshot shape.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A snapshot of one boot's delivery-layer computations, plus the
/// extension slots higher layers use.
///
/// Encoding: JSON. Extension byte-strings that are not valid UTF-8
/// must be pre-encoded (base64 or hex) by the layer that owns them
/// — JSON is not a byte-string codec. The delivery layer's own
/// fields are all text or byte-strings-known-to-be-text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Snapshot format version. Bumped when the on-disk shape
    /// changes; readers reject unknown majors.
    pub schema_version: u32,

    /// Manifest bytes exactly as fetched. Kept alongside the
    /// derived state so callers can re-derive the snapshot key
    /// and inspect what the snapshot was built from without a
    /// separate fetch.
    pub manifest_bytes: Vec<u8>,

    /// Key id whose signature verified the manifest, `None` when
    /// the deploy allowed an unsigned manifest.
    pub verified_kid: Option<String>,

    /// Digest closure the resolver will fetch, in the same order
    /// `wasmos-manifest-codec::walk_digests` produced.
    pub digest_closure: Vec<String>,

    /// Extension slots for higher layers. Keys are namespaced
    /// (`"resolver:v1"`, `"wizer:wasmos-init:v1"`, etc.) so
    /// distinct layers can add and evolve independently.
    ///
    /// Uses [`BTreeMap`] rather than `HashMap` so on-disk JSON is
    /// deterministic — helpful for content-addressing the
    /// snapshot itself later (D5 territory).
    #[serde(default)]
    pub extensions: BTreeMap<String, Vec<u8>>,
}

impl Snapshot {
    pub const CURRENT_SCHEMA_VERSION: u32 = 1;

    #[must_use]
    pub fn new(manifest_bytes: Vec<u8>) -> Self {
        Self {
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            manifest_bytes,
            verified_kid: None,
            digest_closure: Vec::new(),
            extensions: BTreeMap::new(),
        }
    }
}
