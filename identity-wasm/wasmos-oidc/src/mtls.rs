//! RFC 8705 mutual-TLS client-certificate binding helpers.
//!
//! wasmos does NOT set up TLS connections — that's transport code
//! (rustls, native-tls, whatever a consumer wires in). This module
//! provides the wire-format helpers so a caller can:
//!
//! 1. Compute the `x5t#S256` thumbprint of a client certificate to
//!    include in the `cnf.x5t#S256` claim of a token request
//!    (RFC 8705 §3.1). The authorization server binds the issued
//!    access token to this thumbprint.
//! 2. Verify that a received access token's `cnf.x5t#S256` matches
//!    the peer certificate presented during the mTLS handshake
//!    (RFC 8705 §3.2). Resource servers use this to confirm
//!    proof-of-possession.
//!
//! The `cnf.x5t#S256` claim is already declared in
//! `wasmos:identity/tokens.wit` under `token-extensions`; this module
//! produces the value that goes into that field. Complements the DPoP
//! module ([`crate::dpop`]) which offers the alternative
//! proof-of-possession scheme (RFC 9449 vs RFC 8705).
//!
//! The thumbprint is computed over the **DER-encoded** X.509
//! certificate. Callers hand in the raw DER bytes — this module does
//! not parse the certificate, so no X.509 crate dep leaks in.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sha2::{Digest, Sha256};

/// Compute the `x5t#S256` thumbprint of a DER-encoded X.509
/// certificate (RFC 8705 §3.1).
///
/// The result is `base64url(sha256(cert_der))` with no padding — the
/// same 43-character shape a JWK thumbprint takes.
pub fn compute_x5t_s256(cert_der: &[u8]) -> String {
    let hash = Sha256::digest(cert_der);
    URL_SAFE_NO_PAD.encode(hash)
}

/// Verify that a `cnf.x5t#S256` claim value matches a given
/// DER-encoded certificate (RFC 8705 §3.2).
///
/// Returns `true` iff `claim_value` equals `compute_x5t_s256(cert_der)`
/// byte-for-byte. The comparison is deliberately not constant-time —
/// the thumbprint is a public value and there is no secret to protect
/// against timing side channels.
pub fn verify_x5t_s256(claim_value: &str, cert_der: &[u8]) -> bool {
    compute_x5t_s256(cert_der) == claim_value
}

/// A confirmation-claim wrapper around a computed thumbprint.
///
/// Ergonomic layer over [`compute_x5t_s256`] / [`verify_x5t_s256`]
/// for callers that hold onto the binding across many verify calls
/// (e.g. a resource server keeping the thumbprint from a validated
/// token to compare against every incoming request's peer cert).
///
/// The thumbprint is public information; `Clone` and `Debug` do not
/// leak anything sensitive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MtlsBinding {
    thumbprint: String,
}

impl MtlsBinding {
    /// Construct a binding from a DER-encoded certificate.
    pub fn from_cert_der(cert_der: &[u8]) -> Self {
        Self {
            thumbprint: compute_x5t_s256(cert_der),
        }
    }

    /// Construct a binding from an already-computed thumbprint (e.g.
    /// one extracted from a JWT's `cnf.x5t#S256` claim).
    pub fn from_thumbprint(thumbprint: impl Into<String>) -> Self {
        Self {
            thumbprint: thumbprint.into(),
        }
    }

    /// The raw base64url-encoded thumbprint (the value that goes into
    /// or came out of a `cnf.x5t#S256` claim).
    pub fn thumbprint(&self) -> &str {
        &self.thumbprint
    }

    /// Verify that a peer certificate matches this binding.
    pub fn matches_cert(&self, cert_der: &[u8]) -> bool {
        self.thumbprint == compute_x5t_s256(cert_der)
    }
}
