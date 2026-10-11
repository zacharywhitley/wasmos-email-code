//! §37 KV cache keying — content-addressed prefix identity.
//!
//! # What "keying" means
//!
//! The spec §37 lists six axes a reusable KV entry MUST bind:
//! model digest, tokenizer digest, engine semantic version,
//! execution precision, token sequence, relevant model
//! options. Two prefixes with identical token bytes but
//! different model digests MUST NOT alias.
//!
//! This module turns those axes into a stable content-address
//! ([`KvKey`]) that any prefix-cache implementation can key on
//! without inventing its own hash discipline.
//!
//! # Not: the cache itself
//!
//! [`KvKey`] is *identity*. A cache (in-memory LRU, disk-backed
//! sled, etc.) is a follow-on that consumes this key. Keeping
//! the two separate lets prefix-cache implementations swap
//! without touching the identity contract — the discipline the
//! spec calls out ("Never reuse a cache solely because prompt
//! strings match. Tokenizer or model differences invalidate
//! it.") lives here, not in each cache impl.

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// Content-addressed identity for a KV-cache prefix.
///
/// Two `KvKey`s compare equal iff every axis matches.
/// [`KvKey::content_hash`] gives a fixed-32-byte content hash
/// suitable as a filesystem key or in-memory map key.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct KvKey {
    /// Digest of the model weights this prefix was decoded
    /// against. Typically the manifest's `content` digest.
    pub model_digest: String,
    /// Digest of the tokenizer that produced the token
    /// sequence. When the engine uses its own integrated
    /// tokenizer, this is a stable identifier for THAT
    /// tokenizer (e.g., `"llama-cpp-internal"` + the model
    /// digest, since llama.cpp's tokenizer is coupled to the
    /// GGUF).
    pub tokenizer_digest: String,
    /// Semantic version of the engine that decoded this
    /// prefix. Bumping the engine invalidates the cache — a
    /// llama.cpp binary layout change can shift KV state
    /// bit-for-bit.
    pub engine_semver: String,
    /// Execution precision — a prefix decoded in fp16 doesn't
    /// share KV state with one decoded in q4.
    pub precision: String,
    /// The token sequence the prefix represents. Stored as
    /// u32 so it round-trips through JSON without loss.
    pub token_sequence: Vec<u32>,
    /// Free-form model options that AFFECT the KV shape (e.g.,
    /// n_ctx, rope_freq_base). Options that only shape
    /// sampling (temperature, seed) MUST NOT be in here —
    /// they don't affect the decoded KV.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_options: Vec<(String, String)>,
}

impl KvKey {
    /// Compute the 32-byte content hash: sha256 of a canonical
    /// serialization of every axis. Same key → same hash
    /// across processes.
    pub fn content_hash(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        // Length-prefix every field so a field boundary in
        // one payload can't collide with the middle of a
        // longer field in another. The u32 length prefix
        // fits every reasonable value.
        let push = |h: &mut Sha256, tag: &[u8], bytes: &[u8]| {
            h.update(tag);
            h.update(&(bytes.len() as u32).to_le_bytes());
            h.update(bytes);
        };
        push(&mut h, b"model:", self.model_digest.as_bytes());
        push(&mut h, b"tok:", self.tokenizer_digest.as_bytes());
        push(&mut h, b"eng:", self.engine_semver.as_bytes());
        push(&mut h, b"prec:", self.precision.as_bytes());
        push(&mut h, b"tokseq_len:", &(self.token_sequence.len() as u32).to_le_bytes());
        for t in &self.token_sequence {
            h.update(&t.to_le_bytes());
        }
        push(&mut h, b"opts_len:", &(self.model_options.len() as u32).to_le_bytes());
        for (k, v) in &self.model_options {
            push(&mut h, b"opt_k:", k.as_bytes());
            push(&mut h, b"opt_v:", v.as_bytes());
        }
        h.finalize().into()
    }

    /// Hex-encoded content hash — convenient for filesystem
    /// paths / log lines.
    pub fn content_hash_hex(&self) -> String {
        let bytes = self.content_hash();
        let mut s = String::with_capacity(64);
        for b in bytes {
            use std::fmt::Write as _;
            write!(&mut s, "{b:02x}").expect("write to String");
        }
        s
    }

    /// Whether `other` is a proper prefix of `self` for the
    /// same model / tokenizer / engine / precision. Prefix
    /// hits let a cache reuse the front N tokens of a longer
    /// generation.
    ///
    /// Returns `None` when the identity axes don't match —
    /// prefix comparison is meaningless across model /
    /// tokenizer boundaries.
    pub fn shares_prefix_with(&self, other: &KvKey) -> Option<usize> {
        if self.model_digest != other.model_digest
            || self.tokenizer_digest != other.tokenizer_digest
            || self.engine_semver != other.engine_semver
            || self.precision != other.precision
            || self.model_options != other.model_options
        {
            return None;
        }
        let n = self
            .token_sequence
            .iter()
            .zip(other.token_sequence.iter())
            .take_while(|(a, b)| a == b)
            .count();
        Some(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> KvKey {
        KvKey {
            model_digest: "sha256:aaaa".into(),
            tokenizer_digest: "sha256:bbbb".into(),
            engine_semver: "llama-cpp/0.1".into(),
            precision: "fp16".into(),
            token_sequence: vec![1, 2, 3, 4, 5],
            model_options: vec![("n_ctx".into(), "2048".into())],
        }
    }

    #[test]
    fn identical_keys_hash_equal() {
        let a = base();
        let b = base();
        assert_eq!(a.content_hash(), b.content_hash());
        assert_eq!(a.content_hash_hex(), b.content_hash_hex());
    }

    #[test]
    fn different_model_hashes_differ() {
        let a = base();
        let mut b = base();
        b.model_digest = "sha256:zzzz".into();
        assert_ne!(a.content_hash(), b.content_hash());
    }

    #[test]
    fn different_tokenizer_hashes_differ() {
        let a = base();
        let mut b = base();
        b.tokenizer_digest = "sha256:zzzz".into();
        assert_ne!(a.content_hash(), b.content_hash());
    }

    #[test]
    fn different_engine_semver_hashes_differ() {
        let a = base();
        let mut b = base();
        b.engine_semver = "llama-cpp/0.2".into();
        assert_ne!(a.content_hash(), b.content_hash());
    }

    #[test]
    fn different_precision_hashes_differ() {
        // Spec: "a prefix decoded in fp16 doesn't share KV
        // state with one decoded in q4"
        let a = base();
        let mut b = base();
        b.precision = "q4".into();
        assert_ne!(a.content_hash(), b.content_hash());
    }

    #[test]
    fn different_token_sequence_hashes_differ() {
        let a = base();
        let mut b = base();
        b.token_sequence = vec![1, 2, 3, 4, 6];
        assert_ne!(a.content_hash(), b.content_hash());
    }

    #[test]
    fn different_model_options_hash_differ() {
        let a = base();
        let mut b = base();
        b.model_options = vec![("n_ctx".into(), "4096".into())];
        assert_ne!(a.content_hash(), b.content_hash());
    }

    #[test]
    fn prefix_share_returns_matching_length() {
        let a = base(); // [1,2,3,4,5]
        let mut b = base();
        b.token_sequence = vec![1, 2, 3];
        assert_eq!(a.shares_prefix_with(&b), Some(3));
    }

    #[test]
    fn prefix_share_returns_none_on_identity_mismatch() {
        let a = base();
        let mut b = base();
        b.model_digest = "sha256:zzzz".into();
        assert_eq!(a.shares_prefix_with(&b), None);
    }

    #[test]
    fn prefix_share_of_disjoint_sequences_is_zero() {
        let mut a = base();
        a.token_sequence = vec![9, 9, 9];
        let mut b = base();
        b.token_sequence = vec![1, 2, 3];
        assert_eq!(a.shares_prefix_with(&b), Some(0));
    }

    #[test]
    fn hex_is_64_chars() {
        let a = base();
        assert_eq!(a.content_hash_hex().len(), 64);
        assert!(a.content_hash_hex().chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn json_roundtrips_key() {
        let a = base();
        let s = serde_json::to_string(&a).unwrap();
        let b: KvKey = serde_json::from_str(&s).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.content_hash(), b.content_hash());
    }
}
