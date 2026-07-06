//! Content-addressed artifact references.

/// Digest algorithm.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DigestAlgorithm {
    Blake3,
    Sha256,
}

/// A content-addressed reference to an artifact.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ArtifactRef {
    /// Content digest (e.g., "blake3:abc123...").
    pub digest: String,
    /// Size in bytes.
    pub size: u64,
    /// Media type (e.g., "application/x-bzimage").
    pub media_type: String,
    /// Source hints for fetching.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ArtifactSource>,
}

/// A source hint for fetching an artifact.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ArtifactSource {
    pub kind: SourceKind,
    pub uri: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceKind {
    File,
    Http,
    Registry,
    Peer,
}

impl ArtifactRef {
    /// Extract the algorithm prefix from the digest string.
    pub fn algorithm(&self) -> Option<&str> {
        self.digest.split(':').next()
    }

    /// Extract the hex portion of the digest.
    pub fn hex(&self) -> Option<&str> {
        self.digest.split(':').nth(1)
    }
}
