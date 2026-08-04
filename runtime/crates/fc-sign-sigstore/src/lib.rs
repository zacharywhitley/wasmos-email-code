//! Sigstore-backed FortuneCookie signer.
//!
//! This crate ships an [`fc_issuer::Signer`] implementation that
//! produces the "keyless" shape the sigstore ecosystem uses: a
//! per-artifact ephemeral Ed25519 keypair whose public counterpart is
//! bound to a caller-supplied OIDC identity by a Fulcio-issued short-
//! lived X.509 certificate, and (optionally) a Rekor inclusion proof
//! that anchors the signature in a public transparency log.
//!
//! Design shape and rationale live in
//! `spec/notes/sigstore-integration.md`. The short version:
//!
//! * The signer generates the ephemeral Ed25519 keypair on
//!   construction and immediately POSTs its public key + the caller's
//!   OIDC token to a Fulcio instance. The returned cert chain is
//!   attached to every FC signature this signer emits, as
//!   `x5chain` evidence (COSE label 33, FC-0006 §Registered evidence
//!   labels).
//! * When a `RekorClient` is supplied, the signer additionally signs
//!   the canonical manifest hash with the same ephemeral key, POSTs a
//!   `hashedrekord@0.0.1` proposal to Rekor, and embeds the returned
//!   inclusion proof as `rekor-inclusion` evidence (private label
//!   -65537). This has to happen *before* [`fc_issuer::Signer::sign`]
//!   is called because both entries live in the protected header and
//!   are covered by the FC signature.
//! * The private key is dropped as soon as the signer is dropped —
//!   there is no key export, no re-use across artifacts.
//!
//! Trust-list shape (Shape 1 in the design note): callers wire the
//! resulting envelope to a verifier that trusts `did:key:<hash of
//! ephemeral pubkey>` per artifact, or that trusts the Fulcio root and
//! lets a Stage-2 verifier component do the OIDC-identity binding.
//! Shape 2 (a dedicated `sigstore-oidc` principal scheme via FC-0021)
//! is a follow-on.

#![deny(missing_docs)]

pub mod fulcio;
pub mod rekor;
pub mod signer;

pub use fulcio::{FulcioClient, FulcioError};
pub use rekor::{RekorClient, RekorError, RekorProof};
pub use signer::{SigstoreSigner, SigstoreSignerError};
