//! SHA-256 digest of canonical CBOR bytes.
//!
//! Two graphs whose canonical bytes agree hash to the same 32-
//! byte digest; two graphs with different canonical bytes hash
//! to different digests.  That's the content-addressed pipeline
//! id the resolver + registry consume.

use sha2::{Digest, Sha256};

/// SHA-256 of the given canonical bytes.  Always 32 bytes.
pub fn digest(canonical_bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(canonical_bytes);
    hasher.finalize().into()
}

/// Render a digest as the standard lowercase hex string.
pub fn digest_hex(digest: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in digest {
        use core::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_is_32_bytes() {
        let d = digest(b"hello");
        assert_eq!(d.len(), 32);
    }

    #[test]
    fn same_input_same_digest() {
        assert_eq!(digest(b"pipeline"), digest(b"pipeline"));
    }

    #[test]
    fn different_input_different_digest() {
        assert_ne!(digest(b"pipeline-a"), digest(b"pipeline-b"));
    }

    #[test]
    fn digest_hex_is_64_chars() {
        let d = digest(b"anything");
        assert_eq!(digest_hex(&d).len(), 64);
    }

    #[test]
    fn digest_hex_matches_known_vector() {
        // SHA-256 of the empty string.
        let d = digest(b"");
        assert_eq!(
            digest_hex(&d),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        );
    }
}
