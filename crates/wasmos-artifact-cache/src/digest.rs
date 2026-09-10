//! Digest parsing and verification.
//!
//! The wire format is `"<algo>:<hex>"` — the same shape the
//! `host:artifact-fetch` guest contract accepts and the
//! `wasmos:manifest` records use to name components. The two
//! algorithms in use in-tree are blake3 (default,
//! `wit/deps/wasmos-manifest/types.wit:29`) and sha256 (accepted
//! where blake3 is unavailable).

use crate::error::FetchError;

/// Which digest algorithm produced a hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DigestAlgo {
    Blake3,
    Sha256,
}

impl DigestAlgo {
    #[must_use]
    pub const fn scheme(self) -> &'static str {
        match self {
            Self::Blake3 => "blake3",
            Self::Sha256 => "sha256",
        }
    }

    #[must_use]
    pub const fn hex_len(self) -> usize {
        // blake3 and sha256 are both 32-byte digests -> 64 hex chars.
        match self {
            Self::Blake3 | Self::Sha256 => 64,
        }
    }

    fn parse_scheme(s: &str) -> Result<Self, FetchError> {
        match s {
            "blake3" => Ok(Self::Blake3),
            "sha256" => Ok(Self::Sha256),
            other => Err(FetchError::InvalidArgument(format!(
                "unsupported digest scheme: {other}"
            ))),
        }
    }
}

/// A parsed, validated content digest.
///
/// Construct via [`Digest::parse`]. The invariant is that `algo` is
/// one of the supported schemes and `bytes.len()` matches
/// [`DigestAlgo::hex_len`] / 2.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Digest {
    algo: DigestAlgo,
    bytes: Vec<u8>,
}

impl Digest {
    /// Parse a `"<algo>:<hex>"` string.
    ///
    /// # Errors
    ///
    /// Returns [`FetchError::InvalidArgument`] on any of:
    /// - missing `:` separator
    /// - unknown algorithm prefix
    /// - hex length wrong for the named algorithm
    /// - non-hex characters in the hex portion
    pub fn parse(s: &str) -> Result<Self, FetchError> {
        let (scheme, hex_part) = s.split_once(':').ok_or_else(|| {
            FetchError::InvalidArgument(format!("digest missing ':' separator: {s}"))
        })?;
        let algo = DigestAlgo::parse_scheme(scheme)?;
        if hex_part.len() != algo.hex_len() {
            return Err(FetchError::InvalidArgument(format!(
                "digest hex length {} does not match {} expected {}",
                hex_part.len(),
                algo.scheme(),
                algo.hex_len(),
            )));
        }
        let bytes = hex::decode(hex_part)
            .map_err(|e| FetchError::InvalidArgument(format!("digest hex decode failed: {e}")))?;
        Ok(Self { algo, bytes })
    }

    #[must_use]
    pub const fn algo(&self) -> DigestAlgo {
        self.algo
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    #[must_use]
    pub fn to_string_form(&self) -> String {
        format!("{}:{}", self.algo.scheme(), hex::encode(&self.bytes))
    }

    /// Verify that `content` hashes to this digest.
    ///
    /// # Errors
    ///
    /// Returns [`FetchError::InvalidArgument`] with a mismatch
    /// message when the computed hash does not equal `self.bytes`.
    /// The message shape matches `fetch.wit:33-34` ("a source
    /// returned bytes that did not hash to the requested digest").
    pub fn verify(&self, content: &[u8]) -> Result<(), FetchError> {
        let computed = match self.algo {
            DigestAlgo::Blake3 => blake3::hash(content).as_bytes().to_vec(),
            DigestAlgo::Sha256 => {
                use sha2::{Digest as _, Sha256};
                let mut hasher = Sha256::new();
                hasher.update(content);
                hasher.finalize().to_vec()
            }
        };
        if computed == self.bytes {
            Ok(())
        } else {
            Err(FetchError::InvalidArgument(format!(
                "digest mismatch: expected {} got {}:{}",
                self.to_string_form(),
                self.algo.scheme(),
                hex::encode(&computed),
            )))
        }
    }

    /// Compute the blake3 digest of `content`. Convenience for
    /// tests and for tools building CAS contents.
    #[must_use]
    pub fn blake3_of(content: &[u8]) -> Self {
        Self {
            algo: DigestAlgo::Blake3,
            bytes: blake3::hash(content).as_bytes().to_vec(),
        }
    }

    /// Compute the sha256 digest of `content`.
    #[must_use]
    pub fn sha256_of(content: &[u8]) -> Self {
        use sha2::{Digest as _, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(content);
        Self {
            algo: DigestAlgo::Sha256,
            bytes: hasher.finalize().to_vec(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_blake3_and_sha256() {
        let content = b"hello wasmos";
        let d3 = Digest::blake3_of(content);
        let d2 = Digest::sha256_of(content);
        assert_eq!(d3.algo(), DigestAlgo::Blake3);
        assert_eq!(d2.algo(), DigestAlgo::Sha256);

        let parsed = Digest::parse(&d3.to_string_form()).unwrap();
        assert_eq!(parsed, d3);
    }

    #[test]
    fn verify_roundtrip() {
        let content = b"wasmos verifies its bytes";
        let d = Digest::blake3_of(content);
        d.verify(content).unwrap();
        assert!(matches!(
            d.verify(b"different bytes"),
            Err(FetchError::InvalidArgument(_))
        ));
    }

    #[test]
    fn rejects_bad_shape() {
        assert!(matches!(
            Digest::parse("no-colon-here"),
            Err(FetchError::InvalidArgument(_))
        ));
        assert!(matches!(
            Digest::parse("md5:deadbeef"),
            Err(FetchError::InvalidArgument(_))
        ));
        assert!(matches!(
            Digest::parse("blake3:tooshort"),
            Err(FetchError::InvalidArgument(_))
        ));
        assert!(matches!(
            Digest::parse(&format!("blake3:{}", "zz".repeat(32))),
            Err(FetchError::InvalidArgument(_))
        ));
    }

    /// Conformance driver. Reads `tests/conformance/digest-parse.json`
    /// — the same file `packages/wasmos-shim/src/digest.test.ts`
    /// iterates — and asserts the Rust `Digest::parse` /
    /// `Digest::verify` agree with the pinned outcome on every case.
    /// All parse rejections surface as `FetchError::InvalidArgument`
    /// (the Rust arm of the shared `invalid-digest` taxonomy tag);
    /// verify mismatches surface the same way. Regenerate with
    /// `just regen-conformance-vectors`; see
    /// `tests/conformance/README.md`.
    mod conformance {
        use std::path::PathBuf;

        use base64::engine::general_purpose::STANDARD as B64_STANDARD;
        use base64::Engine as _;
        use serde::Deserialize;

        use super::{Digest, FetchError};

        /// Tagged on the `parse` field — serde `untagged` mis-picks
        /// the first variant whose fields all match, and every case
        /// here has a `parse` field.
        #[derive(Debug, Deserialize)]
        #[serde(tag = "parse", rename_all = "lowercase")]
        enum ParseExpected {
            Ok,
            Reject { tag: String },
        }

        #[derive(Debug, Deserialize)]
        struct ParseCase {
            name: String,
            #[allow(dead_code)]
            description: String,
            input: String,
            expected: ParseExpected,
        }

        #[derive(Debug, Deserialize)]
        struct VerifyExpected {
            verify: String,
        }

        #[derive(Debug, Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct VerifyCase {
            name: String,
            #[allow(dead_code)]
            description: String,
            digest: String,
            content_base64: String,
            expected: VerifyExpected,
            /// The JS shim can't hash blake3 yet (no SubtleCrypto
            /// implementation); those cases are marked `skipJs: true`
            /// in the vector file. Rust always runs both algos.
            #[allow(dead_code)]
            skip_js: bool,
        }

        #[derive(Debug, Deserialize)]
        struct Cases {
            parse: Vec<ParseCase>,
            verify: Vec<VerifyCase>,
        }

        fn vectors_path() -> PathBuf {
            let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            p.pop(); // wasmos-artifact-cache/
            p.pop(); // crates/
            p.push("tests/conformance/digest-parse.json");
            p
        }

        fn load() -> Cases {
            let path = vectors_path();
            let bytes =
                std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
        }

        #[test]
        fn digest_parse_vectors() {
            let cases = load();
            assert!(
                !cases.parse.is_empty(),
                "digest-parse.json parse[] must not be empty"
            );

            for c in &cases.parse {
                match &c.expected {
                    ParseExpected::Ok => {
                        Digest::parse(&c.input).unwrap_or_else(|e| {
                            panic!("case `{}`: expected parse ok, got {e:?}", c.name)
                        });
                    }
                    ParseExpected::Reject { tag: taxonomy } => {
                        assert_eq!(
                            taxonomy, "invalid-digest",
                            "case `{}`: this crate only maps `invalid-digest`; got `{taxonomy}`",
                            c.name
                        );
                        let result = Digest::parse(&c.input);
                        match result {
                            Err(FetchError::InvalidArgument(_)) => { /* mapped */ }
                            other => {
                                panic!("case `{}`: expected InvalidArgument, got {other:?}", c.name)
                            }
                        }
                    }
                }
            }
        }

        #[test]
        fn digest_verify_vectors() {
            let cases = load();
            assert!(
                !cases.verify.is_empty(),
                "digest-parse.json verify[] must not be empty"
            );

            for c in &cases.verify {
                let d = Digest::parse(&c.digest).unwrap_or_else(|e| {
                    panic!("case `{}`: pinned digest failed to parse: {e:?}", c.name)
                });
                let content = B64_STANDARD
                    .decode(c.content_base64.as_bytes())
                    .unwrap_or_else(|e| panic!("case `{}`: contentBase64 decode: {e}", c.name));
                let result = d.verify(&content);
                match c.expected.verify.as_str() {
                    "ok" => {
                        result.unwrap_or_else(|e| {
                            panic!("case `{}`: expected verify ok, got {e:?}", c.name)
                        });
                    }
                    "mismatch" => match result {
                        Err(FetchError::InvalidArgument(_)) => { /* mapped */ }
                        other => panic!(
                            "case `{}`: expected verify mismatch (InvalidArgument), got {other:?}",
                            c.name
                        ),
                    },
                    other => panic!("case `{}`: unknown verify tag `{other}`", c.name),
                }
            }
        }
    }
}
