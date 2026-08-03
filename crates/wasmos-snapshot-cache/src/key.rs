//! Snapshot key derivation.
//!
//! Blake3 of the manifest bytes exactly as delivered. The
//! delivery layer stores the manifest in the snapshot as well —
//! callers who want to reconstruct the key from a loaded
//! snapshot use [`SnapshotKey::from_manifest_bytes`] against
//! `snapshot.manifest_bytes`.

use crate::error::SnapshotError;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SnapshotKey(String);

impl SnapshotKey {
    #[must_use]
    pub fn from_manifest_bytes(manifest_bytes: &[u8]) -> Self {
        let digest = blake3::hash(manifest_bytes);
        Self(hex::encode(digest.as_bytes()))
    }

    /// Parse a hex-encoded key (32-byte blake3 digest → 64 hex chars).
    ///
    /// # Errors
    ///
    /// [`SnapshotError::InvalidKey`] when the input is not 64
    /// hex characters.
    pub fn parse(hex_str: &str) -> Result<Self, SnapshotError> {
        if hex_str.len() != 64 {
            return Err(SnapshotError::InvalidKey(format!(
                "expected 64 hex chars, got {}",
                hex_str.len()
            )));
        }
        hex::decode(hex_str).map_err(|e| SnapshotError::InvalidKey(e.to_string()))?;
        Ok(Self(hex_str.to_lowercase()))
    }

    #[must_use]
    pub fn as_hex(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SnapshotKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_key() {
        let bytes = br#"{"target":{"digest":"blake3:aa"}}"#;
        let k1 = SnapshotKey::from_manifest_bytes(bytes);
        let k2 = SnapshotKey::from_manifest_bytes(bytes);
        assert_eq!(k1, k2);
        assert_eq!(k1.as_hex().len(), 64);
    }

    #[test]
    fn parse_roundtrip() {
        let bytes = b"anything";
        let derived = SnapshotKey::from_manifest_bytes(bytes);
        let parsed = SnapshotKey::parse(derived.as_hex()).unwrap();
        assert_eq!(derived, parsed);
    }

    #[test]
    fn rejects_wrong_length() {
        assert!(SnapshotKey::parse("tooshort").is_err());
        assert!(SnapshotKey::parse(&"a".repeat(65)).is_err());
    }
}
