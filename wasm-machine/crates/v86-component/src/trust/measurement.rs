//! Measurement records — the raw evidence primitive for the
//! trust layer.
//!
//! A [`MeasurementRecord`] is a canonical digest record over a
//! single normalized object.  §4.1 of the design doc: measurement
//! is the raw evidence; signing is a higher-layer assertion.
//! Unsigned measurements are first-class.
//!
//! Each record carries enough metadata to reproduce the digest
//! given the original object: the object type, canonicalization
//! method, digest algorithm, and the resulting digest value.
//! Records are parent-linked per §7 (hash chain model) — every
//! measurement beyond the specification carries a
//! `parent_digest_ref` pointing to its immediate predecessor in
//! the lineage chain.

use super::types::{
    CanonicalizationMethod, DigestAlgorithm, MeasuredObjectType,
    TRUST_SCHEMA_VERSION,
};

// ----------------------------------------------------------------
// MeasurementRecord
// ----------------------------------------------------------------

/// §19.3.1 — a canonical digest record over a single normalized
/// object in the machine lifecycle.
///
/// The lineage chain (§7) is formed by each record's
/// `parent_digest_ref` pointing to the digest of its immediate
/// predecessor:
///
/// ```text
/// spec → manifest → plan → boot-ready → runtime-snapshot
/// ```
///
/// Input-log measurements have their own internal chain and are
/// referenced by runtime snapshot measurements via
/// `input_log_root_ref`.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct MeasurementRecord {
    /// Which object family this measurement covers (§6).
    pub object_type: MeasuredObjectType,
    /// Opaque identifier for the specific object instance.
    /// Machine id for specs/manifests, snapshot id for snapshots,
    /// log id for input logs.
    pub object_id: String,
    /// Trust schema version at the time of measurement.
    pub schema_version: u32,
    /// How the object was serialized before hashing.
    pub canonicalization: CanonicalizationMethod,
    /// Which digest algorithm produced `digest`.
    pub digest_algorithm: DigestAlgorithm,
    /// Hex-encoded digest value.  e.g. `"sha256:abcdef..."`.
    pub digest: String,
    /// Hex-encoded digest of the parent measurement in the
    /// lineage chain.  `None` for the chain root
    /// (typically the specification measurement).
    pub parent_digest_ref: Option<String>,
    /// Optional reference to an input-log chain root that
    /// covers the interval up to this measurement point.
    /// Populated for runtime snapshot measurements when an
    /// input log is attached.
    pub input_log_root_ref: Option<String>,
}

impl MeasurementRecord {
    /// Build a new record with the required fields.  Fills
    /// `schema_version` with [`TRUST_SCHEMA_VERSION`] and
    /// defaults `input_log_root_ref` to `None`.
    pub fn new(
        object_type: MeasuredObjectType,
        object_id: impl Into<String>,
        canonicalization: CanonicalizationMethod,
        digest_algorithm: DigestAlgorithm,
        digest: impl Into<String>,
        parent_digest_ref: Option<String>,
    ) -> Self {
        Self {
            object_type,
            object_id: object_id.into(),
            schema_version: TRUST_SCHEMA_VERSION,
            canonicalization,
            digest_algorithm,
            digest: digest.into(),
            parent_digest_ref,
            input_log_root_ref: None,
        }
    }

    /// Builder: attach an input-log root reference.
    pub fn with_input_log_root(mut self, root: impl Into<String>) -> Self {
        self.input_log_root_ref = Some(root.into());
        self
    }

    /// `true` when this is the chain root (no parent).
    pub fn is_chain_root(&self) -> bool {
        self.parent_digest_ref.is_none()
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

// ----------------------------------------------------------------
// InputLogChainEntry
// ----------------------------------------------------------------

/// A single entry in the append-only input-log hash chain (§11.1).
///
/// Each entry carries a `running_digest` computed as:
///
/// ```text
/// H(previous_running_digest || entry_content_bytes)
/// ```
///
/// The first entry uses an all-zeros previous digest.  The last
/// entry's `running_digest` is the chain root exposed by the
/// input-log integrity manager.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct InputLogChainEntry {
    /// Zero-based index within the log segment.
    pub sequence: u64,
    /// Hex-encoded running digest after this entry.
    pub running_digest: String,
    /// Digest algorithm used.
    pub digest_algorithm: DigestAlgorithm,
}

// ----------------------------------------------------------------
// InputLogIntegrityManifest
// ----------------------------------------------------------------

/// Integrity summary for an input-log segment (§11.2).  Published
/// alongside a runtime snapshot that claims replayability.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct InputLogIntegrityManifest {
    /// The input log this manifest covers.
    pub log_id: String,
    /// Machine id the log belongs to.
    pub machine_id: String,
    /// Number of entries in the covered segment.
    pub entry_count: u64,
    /// Hex-encoded chain root (the running digest after the last
    /// entry).  Empty string if the log has zero entries.
    pub chain_root: String,
    pub digest_algorithm: DigestAlgorithm,
    /// Whether the underlying log was finalized at manifest time.
    pub finalized: bool,
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measurement_record_spec_is_chain_root() {
        let rec = MeasurementRecord::new(
            MeasuredObjectType::Specification,
            "m0",
            CanonicalizationMethod::SortedKeyJson,
            DigestAlgorithm::Sha256,
            "sha256:aaa",
            None,
        );
        assert!(rec.is_chain_root());
        assert_eq!(rec.schema_version, TRUST_SCHEMA_VERSION);
        assert!(rec.input_log_root_ref.is_none());
    }

    #[test]
    fn measurement_record_manifest_has_parent() {
        let rec = MeasurementRecord::new(
            MeasuredObjectType::Manifest,
            "m0",
            CanonicalizationMethod::SortedKeyJson,
            DigestAlgorithm::Sha256,
            "sha256:bbb",
            Some("sha256:aaa".into()),
        );
        assert!(!rec.is_chain_root());
        assert_eq!(rec.parent_digest_ref.as_deref(), Some("sha256:aaa"));
    }

    #[test]
    fn measurement_record_with_input_log_root() {
        let rec = MeasurementRecord::new(
            MeasuredObjectType::RuntimeSnapshot,
            "snap-1",
            CanonicalizationMethod::SortedKeyJson,
            DigestAlgorithm::Sha256,
            "sha256:ccc",
            Some("sha256:bbb".into()),
        )
        .with_input_log_root("sha256:logroot");
        assert_eq!(
            rec.input_log_root_ref.as_deref(),
            Some("sha256:logroot"),
        );
    }

    #[test]
    fn measurement_record_json_roundtrip() {
        let rec = MeasurementRecord::new(
            MeasuredObjectType::BootReady,
            "m0",
            CanonicalizationMethod::SortedKeyJson,
            DigestAlgorithm::Sha256,
            "sha256:ddd",
            Some("sha256:ccc".into()),
        );
        let json = rec.to_json().unwrap();
        assert!(json.contains("\"boot-ready\""));
        let parsed = MeasurementRecord::from_json(&json).unwrap();
        assert_eq!(parsed, rec);
    }

    #[test]
    fn input_log_integrity_manifest_roundtrip() {
        let m = InputLogIntegrityManifest {
            log_id: "log-1".into(),
            machine_id: "m0".into(),
            entry_count: 42,
            chain_root: "sha256:eee".into(),
            digest_algorithm: DigestAlgorithm::Sha256,
            finalized: true,
        };
        let json = serde_json::to_string(&m).unwrap();
        let parsed: InputLogIntegrityManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, m);
    }

    #[test]
    fn input_log_chain_entry_serde() {
        let entry = InputLogChainEntry {
            sequence: 0,
            running_digest: "sha256:000".into(),
            digest_algorithm: DigestAlgorithm::Sha256,
        };
        let json = serde_json::to_string(&entry).unwrap();
        let parsed: InputLogChainEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, entry);
    }
}
