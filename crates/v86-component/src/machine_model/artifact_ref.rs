//! S1 — Artifact reference: content-addressed, source-independent.
//!
//! An ArtifactRef is the fundamental unit of machine identity.
//! It names a piece of content by its digest and describes where
//! that content can be resolved from — without coupling identity
//! to location.
//!
//! Key rule: the digest is the identity. Sources are hints.

use std::collections::BTreeSet;

// ================================================================
// Digest
// ================================================================

/// Content digest algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DigestAlgorithm {
    Blake3,
    Sha256,
}

impl DigestAlgorithm {
    pub fn prefix(&self) -> &'static str {
        match self {
            Self::Blake3 => "blake3",
            Self::Sha256 => "sha256",
        }
    }
}

// ================================================================
// Artifact reference
// ================================================================

/// A content-addressed reference to a machine artifact.
///
/// The digest is the identity. Sources are resolvable locations
/// where the content can be fetched. Multiple sources enable
/// redundancy and migration without changing identity.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ArtifactRef {
    /// Content digest (e.g., "blake3:abc123...").
    pub digest: String,
    /// Size in bytes.
    pub size: u64,
    /// Media type (e.g., "application/wasm", "application/x-bzimage").
    pub media_type: String,
    /// Resolvable source URIs, ordered by preference.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ArtifactSource>,
}

/// A resolvable source for an artifact.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ArtifactSource {
    /// URI (e.g., "local:/path", "s3://bucket/key", "https://...").
    pub uri: String,
    /// Source transport kind.
    pub kind: SourceKind,
}

/// Transport kind for artifact sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Local,
    S3,
    Https,
    Iroh,
    Ipfs,
    Oci,
}

impl SourceKind {
    pub fn scheme(&self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::S3 => "s3",
            Self::Https => "https",
            Self::Iroh => "iroh",
            Self::Ipfs => "ipfs",
            Self::Oci => "oci",
        }
    }
}

// ================================================================
// Well-known media types
// ================================================================

pub const MEDIA_WASM_COMPONENT: &str = "application/wasm";
pub const MEDIA_BZIMAGE: &str = "application/x-bzimage";
pub const MEDIA_INITRD: &str = "application/x-cpio";
pub const MEDIA_DISK_RAW: &str = "application/x-raw-disk-image";
pub const MEDIA_DISK_QCOW2: &str = "application/x-qcow2";
pub const MEDIA_SNAPSHOT: &str = "application/x-wasmmachine-snapshot";
pub const MEDIA_MANIFEST: &str = "application/x-wasmmachine-manifest+json";
pub const MEDIA_POLICY: &str = "application/x-wasmmachine-policy+json";
pub const MEDIA_TOOL_PACKAGE: &str = "application/x-wasmmachine-tool+wasm";

// ================================================================
// Validation
// ================================================================

#[derive(Debug, Clone)]
pub struct RefValidation {
    pub valid: bool,
    pub errors: Vec<String>,
}

impl ArtifactRef {
    /// Validate the artifact reference.
    pub fn validate(&self) -> RefValidation {
        let mut errors = Vec::new();

        // Digest format
        if !self.digest.contains(':') {
            errors.push("digest must be algorithm:hex (e.g., blake3:abc...)".into());
        } else {
            let parts: Vec<&str> = self.digest.splitn(2, ':').collect();
            if parts.len() != 2 {
                errors.push("digest must be algorithm:hex".into());
            } else {
                let algo = parts[0];
                let hex = parts[1];
                if algo != "blake3" && algo != "sha256" {
                    errors.push(format!("unsupported digest algorithm: {}", algo));
                }
                if hex.is_empty() {
                    errors.push("digest hex portion is empty".into());
                }
                if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                    errors.push("digest hex contains non-hex characters".into());
                }
            }
        }

        // Size
        if self.size == 0 {
            errors.push("size must be > 0".into());
        }

        // Media type
        if self.media_type.is_empty() {
            errors.push("media_type is required".into());
        }

        // Sources (optional but if present, must have valid URIs)
        for source in &self.sources {
            if source.uri.is_empty() {
                errors.push("source URI is empty".into());
            }
        }

        RefValidation {
            valid: errors.is_empty(),
            errors,
        }
    }

    /// Get the digest algorithm.
    pub fn algorithm(&self) -> Option<DigestAlgorithm> {
        let algo = self.digest.split(':').next()?;
        match algo {
            "blake3" => Some(DigestAlgorithm::Blake3),
            "sha256" => Some(DigestAlgorithm::Sha256),
            _ => None,
        }
    }

    /// Get the hex portion of the digest.
    pub fn digest_hex(&self) -> &str {
        self.digest.split(':').nth(1).unwrap_or("")
    }

    /// Add a source URI.
    pub fn add_source(&mut self, kind: SourceKind, uri: &str) {
        self.sources.push(ArtifactSource {
            uri: uri.into(),
            kind,
        });
    }

    /// Get sources of a specific kind.
    pub fn sources_by_kind(&self, kind: SourceKind) -> Vec<&ArtifactSource> {
        self.sources.iter().filter(|s| s.kind == kind).collect()
    }

    /// Whether this ref has any local sources.
    pub fn has_local(&self) -> bool {
        self.sources.iter().any(|s| s.kind == SourceKind::Local)
    }

    /// Whether this ref has any remote sources.
    pub fn has_remote(&self) -> bool {
        self.sources.iter().any(|s| s.kind != SourceKind::Local)
    }
}

// ================================================================
// Builder
// ================================================================

/// Build an ArtifactRef.
pub fn artifact_ref(digest: &str, size: u64, media_type: &str) -> ArtifactRef {
    ArtifactRef {
        digest: digest.into(),
        size,
        media_type: media_type.into(),
        sources: Vec::new(),
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_ref() -> ArtifactRef {
        let mut r = artifact_ref(
            "blake3:a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2",
            1024,
            MEDIA_WASM_COMPONENT,
        );
        r.add_source(SourceKind::Local, "local:/home/user/.wasmmachine/store/blobs/blake3/a1b2c3d4");
        r.add_source(SourceKind::S3, "s3://wasmmachine-artifacts/blobs/a1b2c3d4");
        r
    }

    #[test]
    fn valid_ref_passes() {
        let r = valid_ref();
        let v = r.validate();
        assert!(v.valid, "errors: {:?}", v.errors);
    }

    #[test]
    fn empty_digest_rejected() {
        let r = artifact_ref("", 1024, MEDIA_WASM_COMPONENT);
        assert!(!r.validate().valid);
    }

    #[test]
    fn no_algorithm_rejected() {
        let r = artifact_ref("justahexstring", 1024, MEDIA_WASM_COMPONENT);
        assert!(!r.validate().valid);
    }

    #[test]
    fn unsupported_algorithm_rejected() {
        let r = artifact_ref("md5:abc123", 1024, MEDIA_WASM_COMPONENT);
        assert!(!r.validate().valid);
    }

    #[test]
    fn zero_size_rejected() {
        let r = artifact_ref("blake3:abc123", 0, MEDIA_WASM_COMPONENT);
        assert!(!r.validate().valid);
    }

    #[test]
    fn empty_media_type_rejected() {
        let r = artifact_ref("blake3:abc123", 1024, "");
        assert!(!r.validate().valid);
    }

    #[test]
    fn algorithm_extraction() {
        let r = valid_ref();
        assert_eq!(r.algorithm(), Some(DigestAlgorithm::Blake3));

        let r2 = artifact_ref("sha256:abcd", 100, MEDIA_BZIMAGE);
        assert_eq!(r2.algorithm(), Some(DigestAlgorithm::Sha256));
    }

    #[test]
    fn digest_hex_extraction() {
        let r = valid_ref();
        assert_eq!(r.digest_hex(), "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2");
    }

    #[test]
    fn source_filtering() {
        let r = valid_ref();
        assert_eq!(r.sources_by_kind(SourceKind::Local).len(), 1);
        assert_eq!(r.sources_by_kind(SourceKind::S3).len(), 1);
        assert_eq!(r.sources_by_kind(SourceKind::Https).len(), 0);
        assert!(r.has_local());
        assert!(r.has_remote());
    }

    #[test]
    fn json_roundtrip() {
        let r = valid_ref();
        let json = serde_json::to_string_pretty(&r).unwrap();
        let parsed: ArtifactRef = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.digest, r.digest);
        assert_eq!(parsed.size, r.size);
        assert_eq!(parsed.sources.len(), 2);
    }

    #[test]
    fn json_deterministic() {
        let j1 = serde_json::to_string(&valid_ref()).unwrap();
        let j2 = serde_json::to_string(&valid_ref()).unwrap();
        assert_eq!(j1, j2);
    }
}
