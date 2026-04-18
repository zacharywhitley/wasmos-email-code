//! Core trust types — Phase 1 of the Trust / Integrity /
//! Attestation Component.
//!
//! Enumerations, constants, and foundational structures consumed
//! by every subsystem in the trust layer: measurement,
//! signing, policy evaluation, attestation reports, and the
//! disk snapshot format.

/// Schema version for the trust component's serialized objects.
/// Bumped when the wire format of any trust type changes in a
/// backwards-incompatible way.
pub const TRUST_SCHEMA_VERSION: u32 = 1;

// ----------------------------------------------------------------
// MeasuredObjectType
// ----------------------------------------------------------------

/// The family of object being measured.  Each variant maps to one
/// of the six measured object families from §6 of the design doc.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum MeasuredObjectType {
    /// §6.1 — canonical machine specification.
    Specification,
    /// §6.2 — resolved machine manifest (profile, provider,
    /// device versions, artifact hashes).
    Manifest,
    /// §6.3 — assembly plan (resource map, capabilities,
    /// artifact digest references — metadata only per §19.9).
    AssemblyPlan,
    /// §6.4 — boot-ready state manifest + boot handoff digest.
    BootReady,
    /// §6.5 — runtime snapshot descriptor + state manifest.
    RuntimeSnapshot,
    /// §6.6 — input-log manifest + chain root.
    InputLog,
}

impl MeasuredObjectType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Specification => "specification",
            Self::Manifest => "manifest",
            Self::AssemblyPlan => "assembly-plan",
            Self::BootReady => "boot-ready",
            Self::RuntimeSnapshot => "runtime-snapshot",
            Self::InputLog => "input-log",
        }
    }
}

impl std::fmt::Display for MeasuredObjectType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// DigestAlgorithm
// ----------------------------------------------------------------

/// Digest algorithm used for measurement.  v1 only supports
/// SHA-256 (already in the dep tree via `sha2`); the field exists
/// for forward compatibility per §19.12.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum DigestAlgorithm {
    Sha256,
    Blake3,
}

impl DigestAlgorithm {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sha256 => "sha256",
            Self::Blake3 => "blake3",
        }
    }

    pub const fn output_len(self) -> usize {
        match self {
            Self::Sha256 => 32,
            Self::Blake3 => 32,
        }
    }

    /// Hash raw bytes and return a prefixed hex digest string.
    pub fn digest(self, data: &[u8]) -> String {
        match self {
            Self::Sha256 => {
                use sha2::Digest;
                let hash = sha2::Sha256::digest(data);
                let hex: String = hash.iter().map(|b| format!("{:02x}", b)).collect();
                format!("sha256:{}", hex)
            }
            Self::Blake3 => {
                let hash = blake3::hash(data);
                format!("blake3:{}", hash.to_hex())
            }
        }
    }

    /// Parse the algorithm from a digest string prefix.
    pub fn from_digest_prefix(digest: &str) -> Option<Self> {
        if digest.starts_with("sha256:") {
            Some(Self::Sha256)
        } else if digest.starts_with("blake3:") {
            Some(Self::Blake3)
        } else {
            None
        }
    }
}

impl Default for DigestAlgorithm {
    fn default() -> Self {
        Self::Sha256
    }
}

impl std::fmt::Display for DigestAlgorithm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// CanonicalizationMethod
// ----------------------------------------------------------------

/// How the object was serialized before hashing.  §19.8 lock-in:
/// sorted-key JSON via `serde_json::Value` re-serialization.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum CanonicalizationMethod {
    /// Serialize to `serde_json::Value`, re-serialize with sorted
    /// keys.  Deterministic and human-readable.
    SortedKeyJson,
    /// Raw binary — used for opaque blobs (memory chunks, device
    /// state segments) that don't go through serde.
    RawBytes,
}

impl CanonicalizationMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SortedKeyJson => "sorted-key-json",
            Self::RawBytes => "raw-bytes",
        }
    }
}

impl Default for CanonicalizationMethod {
    fn default() -> Self {
        Self::SortedKeyJson
    }
}

impl std::fmt::Display for CanonicalizationMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// SignatureAlgorithm
// ----------------------------------------------------------------

/// Signature algorithm for signed envelopes.  §19.10 lock-in:
/// Ed25519 via `ed25519-dalek`, contingent on wasm32-wasip2
/// compile verification.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum SignatureAlgorithm {
    Ed25519,
    /// ECDSA with P-256 curve — TPM 2.0 native.
    EcdsaP256,
    /// RSA 2048 with PSS padding — TPM 2.0 native.
    Rsa2048Pss,
}

impl SignatureAlgorithm {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ed25519 => "ed25519",
            Self::EcdsaP256 => "ecdsa-p256",
            Self::Rsa2048Pss => "rsa2048-pss",
        }
    }
}

impl Default for SignatureAlgorithm {
    fn default() -> Self {
        Self::Ed25519
    }
}

impl std::fmt::Display for SignatureAlgorithm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// TrustOutcome
// ----------------------------------------------------------------

/// Result of a trust policy evaluation.  §9.3 of the design doc.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum TrustOutcome {
    Allow,
    AllowWithWarnings,
    Deny,
}

impl TrustOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::AllowWithWarnings => "allow-with-warnings",
            Self::Deny => "deny",
        }
    }

    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::Allow | Self::AllowWithWarnings)
    }
}

impl std::fmt::Display for TrustOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// SnapshotKind
// ----------------------------------------------------------------

/// How the snapshot was captured.  v1 only supports `Quiesced`
/// per the snapshot subsystem spec §2.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum SnapshotKind {
    /// Machine paused at a controlled point, timers/devices
    /// synchronized, then serialized.  The only supported trust
    /// boundary in v1.
    Quiesced,
}

impl SnapshotKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Quiesced => "quiesced",
        }
    }
}

impl Default for SnapshotKind {
    fn default() -> Self {
        Self::Quiesced
    }
}

impl std::fmt::Display for SnapshotKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// StorageAttachmentMode
// ----------------------------------------------------------------

/// How mutable storage is represented in a snapshot.  §6.4 of
/// the snapshot subsystem spec.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum StorageAttachmentMode {
    /// Snapshot records base image identity + hash only.  No
    /// mutable state included.
    BaseOnly,
    /// Snapshot records base image identity + hash plus a
    /// serialized overlay/delta file.
    Overlay,
}

impl StorageAttachmentMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BaseOnly => "base-only",
            Self::Overlay => "overlay",
        }
    }
}

impl std::fmt::Display for StorageAttachmentMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_object_type_labels() {
        assert_eq!(MeasuredObjectType::Specification.as_str(), "specification");
        assert_eq!(MeasuredObjectType::Manifest.as_str(), "manifest");
        assert_eq!(MeasuredObjectType::AssemblyPlan.as_str(), "assembly-plan");
        assert_eq!(MeasuredObjectType::BootReady.as_str(), "boot-ready");
        assert_eq!(MeasuredObjectType::RuntimeSnapshot.as_str(), "runtime-snapshot");
        assert_eq!(MeasuredObjectType::InputLog.as_str(), "input-log");
    }

    #[test]
    fn digest_algorithm_defaults_to_sha256() {
        assert_eq!(DigestAlgorithm::default(), DigestAlgorithm::Sha256);
        assert_eq!(DigestAlgorithm::Sha256.output_len(), 32);
    }

    #[test]
    fn canonicalization_defaults_to_sorted_key_json() {
        assert_eq!(
            CanonicalizationMethod::default(),
            CanonicalizationMethod::SortedKeyJson,
        );
    }

    #[test]
    fn trust_outcome_ordering() {
        assert!(TrustOutcome::Allow < TrustOutcome::AllowWithWarnings);
        assert!(TrustOutcome::AllowWithWarnings < TrustOutcome::Deny);
    }

    #[test]
    fn trust_outcome_is_allowed() {
        assert!(TrustOutcome::Allow.is_allowed());
        assert!(TrustOutcome::AllowWithWarnings.is_allowed());
        assert!(!TrustOutcome::Deny.is_allowed());
    }

    #[test]
    fn snapshot_kind_defaults_to_quiesced() {
        assert_eq!(SnapshotKind::default(), SnapshotKind::Quiesced);
    }

    #[test]
    fn trust_schema_version_is_one() {
        assert_eq!(TRUST_SCHEMA_VERSION, 1);
    }

    #[test]
    fn measured_object_type_serde_roundtrip() {
        let json = serde_json::to_string(&MeasuredObjectType::BootReady).unwrap();
        assert_eq!(json, "\"boot-ready\"");
        let parsed: MeasuredObjectType = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, MeasuredObjectType::BootReady);
    }

    #[test]
    fn trust_outcome_serde_roundtrip() {
        let json = serde_json::to_string(&TrustOutcome::AllowWithWarnings).unwrap();
        assert_eq!(json, "\"allow-with-warnings\"");
        let parsed: TrustOutcome = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, TrustOutcome::AllowWithWarnings);
    }

    #[test]
    fn storage_attachment_mode_labels() {
        assert_eq!(StorageAttachmentMode::BaseOnly.as_str(), "base-only");
        assert_eq!(StorageAttachmentMode::Overlay.as_str(), "overlay");
    }
}
