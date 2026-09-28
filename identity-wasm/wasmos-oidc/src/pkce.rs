//! PKCE (Proof Key for Code Exchange) helpers — RFC 7636.
//!
//! PKCE binds an OAuth authorization-code grant to the caller that
//! initiated it, so a stolen authorization code cannot be redeemed.
//! The client generates a random [`PkceVerifier`], sends the derived
//! [`PkceChallenge`] on the authorize request, and presents the
//! verifier on the token exchange. The authorization server
//! recomputes the challenge and matches.
//!
//! Slice-scope: ships the helpers so a future Slice D.c
//! (authorization-code flow) can compose them. No wire integration
//! here — call sites live in the flow crate.
//!
//! Design §16 identifies PKCE as wasmos-oidc territory (client-side
//! substrate). §29 S1 (no secret leakage) is preserved by
//! [`PkceVerifier`]'s manual [`Debug`] impl — the verifier is
//! secret-in-transit and must not surface through formatting.

use std::fmt;

use base64::Engine;
use sha2::{Digest, Sha256};

/// A PKCE code verifier — the client-side secret that binds the
/// authorization code to this session (RFC 7636 §4.1).
///
/// Verifiers are 43–128 characters from the URL-unreserved set:
/// `[A-Z a-z 0-9 - . _ ~]`. Base64url encoding of 32 random bytes
/// gives 43 characters (43 * 6 bits = 258 bits, above RFC 7636's
/// recommended 256-bit entropy floor).
///
/// The verifier is a secret in transit — [`Debug`] redacts.
pub struct PkceVerifier(String);

impl PkceVerifier {
    /// Generate a fresh verifier from the operating system's CSPRNG.
    ///
    /// Produces 32 random bytes and base64url-encodes without padding
    /// → 43 characters, within RFC 7636's 43–128 bound.
    ///
    /// # Panics
    ///
    /// Panics if the OS randomness call fails. In practice this
    /// never happens on hosted systems; the only failure surface is
    /// an unavailable syscall (bare-metal or a locked-down sandbox
    /// without `/dev/urandom` + no `getrandom(2)`), and the caller
    /// cannot recover without a working RNG anyway.
    pub fn random() -> Self {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).expect("OS CSPRNG failure");
        Self::from_bytes(bytes)
    }

    /// Construct a verifier from a caller-supplied 32-byte seed.
    ///
    /// Callers use this for deterministic tests. Production code
    /// calls [`PkceVerifier::random`] instead — deterministic
    /// verifiers defeat PKCE's purpose.
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        let value = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        // Guaranteed 43 chars for 32-byte input.
        debug_assert!(value.len() == 43);
        Self(value)
    }

    /// Adopt an already-formed verifier string. Used for testing
    /// against fixed RFC vectors.
    ///
    /// Returns `None` if the string is outside the 43..=128 length
    /// bound or contains characters outside the URL-unreserved set.
    /// This is a *format* check only; entropy is the caller's
    /// responsibility.
    pub fn from_str(s: &str) -> Option<Self> {
        if !(43..=128).contains(&s.len()) {
            return None;
        }
        if !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
        {
            return None;
        }
        Some(Self(s.to_owned()))
    }

    /// Reveal the verifier plaintext. Callers must not log this;
    /// it's a secret in transit and belongs only in the outgoing
    /// token-exchange body.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Derive the RFC 7636 §4.2 S256 challenge:
    /// `base64url(SHA-256(verifier))` with no padding.
    pub fn challenge_s256(&self) -> PkceChallenge {
        let digest = Sha256::digest(self.0.as_bytes());
        let value = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
        PkceChallenge {
            value,
            method: PkceChallengeMethod::S256,
        }
    }

    /// Derive the RFC 7636 §4.2 `plain` challenge (verifier itself).
    ///
    /// Plain is inferior to S256 (defeats PKCE if the initial
    /// request is observable) and RFC 7636 §7.2 recommends S256
    /// wherever possible. Kept because some legacy servers advertise
    /// only `plain` support; the safety choice is at the caller.
    pub fn challenge_plain(&self) -> PkceChallenge {
        PkceChallenge {
            value: self.0.clone(),
            method: PkceChallengeMethod::Plain,
        }
    }
}

impl fmt::Debug for PkceVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PkceVerifier(<redacted len={}>)", self.0.len())
    }
}

/// The server-side challenge derived from a [`PkceVerifier`].
///
/// The challenge is what the client transmits on the authorize
/// request; it's not itself a secret (an attacker who sees the
/// challenge cannot recover the verifier via SHA-256), but the
/// caller still keeps it paired with the verifier so the token
/// exchange can present the matching secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkceChallenge {
    value: String,
    method: PkceChallengeMethod,
}

impl PkceChallenge {
    /// The challenge value to include as the `code_challenge`
    /// parameter on the authorize request.
    pub fn as_str(&self) -> &str {
        &self.value
    }

    /// The method to include as the `code_challenge_method`
    /// parameter. Formats to `"S256"` or `"plain"` per RFC 7636.
    pub fn method(&self) -> PkceChallengeMethod {
        self.method
    }
}

/// RFC 7636 §4.2 challenge derivation methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PkceChallengeMethod {
    /// `code_challenge = code_verifier` (unsafe if the authorize
    /// request is observable). RFC 7636 §7.2 recommends S256.
    Plain,
    /// `code_challenge = base64url(SHA-256(code_verifier))`. The
    /// standard choice.
    S256,
}

impl fmt::Display for PkceChallengeMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plain => f.write_str("plain"),
            Self::S256 => f.write_str("S256"),
        }
    }
}
