//! Ephemeral-key SigstoreSigner.
//!
//! Combines an ephemeral Ed25519 keypair, a [`FulcioClient`] for
//! identity attestation, and an optional [`RekorClient`] for
//! transparency-log inclusion into an [`fc_issuer::Signer`].
//!
//! Usage:
//!
//! ```no_run
//! use fc_sign_sigstore::{FulcioClient, RekorClient, SigstoreSigner};
//! let fulcio = FulcioClient::new("https://fulcio.sigstore.dev");
//! let rekor  = RekorClient::new("https://rekor.sigstore.dev");
//!
//! // The caller supplies an OIDC identity token + the JWT `sub`
//! // claim they extracted from it. This crate does not decode JWTs.
//! # let manifest_bytes: Vec<u8> = vec![];
//! # let manifest: fc_manifest::Manifest = todo!();
//! # let bag: std::collections::BTreeMap<[u8; 32], Vec<u8>> = Default::default();
//! let signer = SigstoreSigner::new(
//!     fulcio,
//!     Some(rekor),
//!     "oidc-jwt-here",
//!     "user@example.com",
//!     &manifest_bytes,
//! )
//! .expect("sigstore bootstrap");
//! let envelope = fc_issuer::issue(&manifest, &bag, &signer).unwrap();
//! ```
//!
//! Under the hood [`SigstoreSigner::new`] performs two network calls
//! before returning: the Fulcio cert issuance, and (if `rekor` is
//! `Some`) the HashedRekord submission. Both must complete before
//! [`fc_issuer::issue`] is called because the resulting cert chain
//! and inclusion proof both live in the protected header the FC
//! signature covers. See the crate-level docs for the design
//! rationale.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ciborium::value::Value as CborValue;
use coset::Label;
use ed25519_dalek::{Signer as _, SigningKey, VerifyingKey};
use fc_issuer::{Signer, SignerError};
use fc_manifest::Principal;
use fc_signature::{Algorithm, HEADER_LABEL_REKOR, HEADER_LABEL_X5CHAIN};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::fulcio::{FulcioCertChain, FulcioClient, FulcioError};
use crate::rekor::{RekorClient, RekorError, RekorProof};

/// An [`fc_issuer::Signer`] whose identity is a Fulcio-issued short-
/// lived cert and whose evidence is a Rekor inclusion proof.
///
/// See the crate-level docs for design shape and lifecycle.
pub struct SigstoreSigner {
    signing_key: SigningKey,
    verifying_key: VerifyingKey,
    cert_chain: FulcioCertChain,
    rekor_proof: Option<RekorProof>,
    /// The `fc.signer` principal spelling used in the protected
    /// header. Defaults to `did:key:z<multibase>` per the sigstore-
    /// integration note's Shape 1 recommendation, but callers can
    /// override with [`SigstoreSigner::with_principal`] to hand-roll
    /// a synthetic Fulcio-anchored spelling (Shape 2).
    principal: Principal,
}

impl std::fmt::Debug for SigstoreSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never render the private key. Only shape-level facts.
        f.debug_struct("SigstoreSigner")
            .field("verifying_key", &hex::encode(self.verifying_key.to_bytes()))
            .field("cert_chain_len", &self.cert_chain.certificates.len())
            .field("has_rekor_proof", &self.rekor_proof.is_some())
            .field("principal", &self.principal)
            .finish()
    }
}

impl SigstoreSigner {
    /// Bootstrap a signer against a live Fulcio + optional Rekor.
    ///
    /// * Generates a fresh Ed25519 keypair from `OsRng`.
    /// * Requests a signing cert from `fulcio`, using `oidc_token` as
    ///   the OIDC bearer credential and the raw Ed25519 signature
    ///   over `oidc_subject` as the proof-of-possession.
    /// * If `rekor` is `Some`, signs `SHA-256(manifest_bytes)` with
    ///   the ephemeral key and submits it as a hashedrekord entry;
    ///   the returned inclusion proof is stamped as evidence.
    ///
    /// `manifest_bytes` MUST be the canonical CBOR encoding of the
    /// manifest that will be handed to [`fc_issuer::issue`] — the
    /// exact bytes [`fc_manifest::Manifest::write`] produces. Passing
    /// a different byte sequence leaves the Rekor proof pointing at
    /// a digest that no consumer can reproduce.
    pub fn new(
        fulcio: FulcioClient,
        rekor: Option<RekorClient>,
        oidc_token: &str,
        oidc_subject: &str,
        manifest_bytes: &[u8],
    ) -> Result<Self, SigstoreSignerError> {
        let mut csprng = rand::rngs::OsRng;
        let signing_key = SigningKey::generate(&mut csprng);
        let verifying_key = signing_key.verifying_key();

        // Proof-of-possession: a raw Ed25519 signature under the
        // ephemeral private key over the OIDC subject bytes. Fulcio
        // recomputes SHA-512(subject) internally per the Ed25519
        // signing algorithm.
        let pop = signing_key.sign(oidc_subject.as_bytes()).to_bytes();
        let cert_chain = fulcio.issue_cert(
            oidc_token,
            &verifying_key.to_bytes(),
            &pop,
            oidc_subject,
        )?;

        let rekor_proof = if let Some(client) = rekor {
            // Rekor's HashedRekord takes the SHA-256 digest of the
            // artifact (here the canonical manifest bytes), a
            // signature over that digest by the same ephemeral key,
            // and the PEM-encoded public key.
            let digest: [u8; 32] = Sha256::digest(manifest_bytes).into();
            let sig_over_digest = signing_key.sign(&digest).to_bytes();
            let pem_public_key = ed25519_public_key_to_pem(&verifying_key);
            Some(client.submit_hashedrekord(
                &digest,
                &sig_over_digest,
                &pem_public_key,
            )?)
        } else {
            None
        };

        let principal = default_did_key_principal(&verifying_key);

        Ok(Self {
            signing_key,
            verifying_key,
            cert_chain,
            rekor_proof,
            principal,
        })
    }

    /// Override the `fc.signer` principal written to the protected
    /// header. Useful for the Shape-2 flow in the sigstore-
    /// integration note where the signer identity is a synthetic
    /// Fulcio-anchored spelling rather than the ephemeral pubkey.
    pub fn with_principal(mut self, principal: Principal) -> Self {
        self.principal = principal;
        self
    }

    /// The Ed25519 verifying key that pairs with the ephemeral
    /// signing key. Callers can use this to configure a Shape-1
    /// verifier trust list.
    pub fn verifying_key(&self) -> &VerifyingKey {
        &self.verifying_key
    }

    /// The Fulcio-issued cert chain, as DER-encoded X.509s (end-
    /// entity first).
    pub fn cert_chain(&self) -> &[Vec<u8>] {
        &self.cert_chain.certificates
    }

    /// The Rekor inclusion proof, if one was fetched.
    pub fn rekor_proof(&self) -> Option<&RekorProof> {
        self.rekor_proof.as_ref()
    }
}

/// Errors from [`SigstoreSigner::new`].
#[derive(Debug, Error)]
pub enum SigstoreSignerError {
    /// The Fulcio call failed.
    #[error("fulcio: {0}")]
    Fulcio(#[from] FulcioError),
    /// The Rekor call failed.
    #[error("rekor: {0}")]
    Rekor(#[from] RekorError),
}

impl Signer for SigstoreSigner {
    fn algorithm(&self) -> Algorithm {
        Algorithm::EdDSA
    }

    fn kid(&self) -> Vec<u8> {
        // 8-byte SHA-256 prefix of the raw pubkey. Deterministic
        // from the ephemeral key, small enough for humans to eyeball
        // in a signature dump, large enough to disambiguate across
        // sibling ephemeral keys minted in the same session.
        let digest = Sha256::digest(self.verifying_key.to_bytes());
        digest[..8].to_vec()
    }

    fn signer_principal(&self) -> Principal {
        self.principal.clone()
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
        Ok(self.signing_key.sign(message).to_bytes().to_vec())
    }

    fn additional_protected_headers(&self) -> Vec<(Label, CborValue)> {
        let mut headers = Vec::with_capacity(2);

        // `x5chain` (label 33) — a CBOR array of DER-encoded certs,
        // end-entity first. RFC 9360 §2.
        let x5chain = CborValue::Array(
            self.cert_chain
                .certificates
                .iter()
                .map(|der| CborValue::Bytes(der.clone()))
                .collect(),
        );
        headers.push((Label::Int(HEADER_LABEL_X5CHAIN), x5chain));

        if let Some(proof) = &self.rekor_proof {
            headers.push((Label::Int(HEADER_LABEL_REKOR), proof.cbor.clone()));
        }

        headers
    }
}

// ---- helpers -------------------------------------------------------

/// Render an Ed25519 public key as PEM. The Rekor hashedrekord entry
/// format accepts either raw or PEM; PEM matches the sigstore
/// ecosystem convention.
fn ed25519_public_key_to_pem(key: &VerifyingKey) -> String {
    // A raw 32-byte Ed25519 pubkey isn't a well-formed
    // SubjectPublicKeyInfo — Rekor tolerates both raw and PEM, but
    // proper SPKI is RFC 8410 §4:
    //   SEQUENCE {
    //     SEQUENCE { OID id-Ed25519 }
    //     BIT STRING <32-byte-key>
    //   }
    // Hand-assembling that DER by hand keeps the crate free of an
    // x509-cert dep for a single 44-byte construction.
    let mut spki = Vec::with_capacity(44);
    // outer SEQUENCE, len 42
    spki.extend_from_slice(&[0x30, 0x2a]);
    // AlgorithmIdentifier SEQUENCE, len 5
    spki.extend_from_slice(&[0x30, 0x05]);
    // OID 1.3.101.112 (id-Ed25519), OBJECT IDENTIFIER, len 3
    spki.extend_from_slice(&[0x06, 0x03, 0x2b, 0x65, 0x70]);
    // BIT STRING, len 33 (1 unused-bits byte + 32-byte key)
    spki.extend_from_slice(&[0x03, 0x21, 0x00]);
    spki.extend_from_slice(&key.to_bytes());

    let b64 = STANDARD.encode(&spki);
    // 64-char line-wrap per RFC 7468.
    let mut wrapped = String::with_capacity(b64.len() + b64.len() / 64 + 64);
    wrapped.push_str("-----BEGIN PUBLIC KEY-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        wrapped.push_str(std::str::from_utf8(chunk).unwrap());
        wrapped.push('\n');
    }
    wrapped.push_str("-----END PUBLIC KEY-----\n");
    wrapped
}

/// A `did:key` spelling of an Ed25519 verifying key, per the
/// did:key method spec: multibase-base58btc encoding of a
/// multicodec prefix `0xed 0x01` followed by the raw 32-byte key.
/// The result is `did:key:z<base58btc>`.
fn default_did_key_principal(key: &VerifyingKey) -> Principal {
    let mut prefixed = Vec::with_capacity(34);
    prefixed.extend_from_slice(&[0xed, 0x01]);
    prefixed.extend_from_slice(&key.to_bytes());
    let b58 = bs58::encode(&prefixed).into_string();
    Principal::did_key(format!("z{b58}"))
}

// Tiny inline base58btc — did:key is the only place we need it and
// the alphabet is stable. Vendored to keep the crate dep footprint
// minimal.
mod bs58 {
    const ALPHABET: &[u8] =
        b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

    pub fn encode(input: &[u8]) -> Encoder<'_> {
        Encoder { input }
    }

    pub struct Encoder<'a> {
        input: &'a [u8],
    }

    impl<'a> Encoder<'a> {
        pub fn into_string(self) -> String {
            // Count leading zeros for later prepending.
            let leading_zeros = self.input.iter().take_while(|b| **b == 0).count();

            // Convert to base-58 by iterated division. The output
            // vector is little-endian in base-58 digit order; we
            // reverse before emitting.
            let mut digits: Vec<u8> = Vec::with_capacity(self.input.len() * 138 / 100 + 1);
            for &byte in self.input {
                let mut carry: u32 = byte as u32;
                for d in digits.iter_mut() {
                    carry += (*d as u32) << 8;
                    *d = (carry % 58) as u8;
                    carry /= 58;
                }
                while carry > 0 {
                    digits.push((carry % 58) as u8);
                    carry /= 58;
                }
            }

            let mut out = String::with_capacity(leading_zeros + digits.len());
            for _ in 0..leading_zeros {
                out.push(ALPHABET[0] as char);
            }
            for d in digits.iter().rev() {
                out.push(ALPHABET[*d as usize] as char);
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ed25519_pubkey_to_pem_is_44_byte_spki() {
        // A raw 32-byte key MUST render as a 44-byte SubjectPublicKey
        // Info per RFC 8410, framed in PEM.
        let key = SigningKey::generate(&mut rand::rngs::OsRng);
        let pem = ed25519_public_key_to_pem(&key.verifying_key());
        assert!(pem.starts_with("-----BEGIN PUBLIC KEY-----\n"));
        assert!(pem.ends_with("-----END PUBLIC KEY-----\n"));

        let parsed = pem::parse(pem.as_bytes()).expect("valid pem");
        let spki = parsed.contents();
        assert_eq!(spki.len(), 44, "Ed25519 SPKI is exactly 44 bytes");
        // Last 32 bytes are the raw pubkey.
        assert_eq!(&spki[12..], key.verifying_key().to_bytes());
    }

    #[test]
    fn did_key_principal_is_stable_and_z_prefixed() {
        // Two calls with the same key must produce identical output.
        // The multibase prefix is `z` for base58btc.
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let a = default_did_key_principal(&key.verifying_key());
        let b = default_did_key_principal(&key.verifying_key());
        assert_eq!(a, b);
        assert!(a.is_did_key());
        let value = &a.value;
        assert!(
            value.starts_with('z'),
            "did:key value must start with 'z': {value}"
        );
        assert!(
            (40..=60).contains(&value.len()),
            "unexpected length: {}",
            value.len()
        );
    }

    #[test]
    fn signer_reports_eddsa_and_stable_kid() {
        // Construct a SigstoreSigner by hand — no network — to test
        // the pure Signer-trait surface. We synthesise a Fulcio
        // chain and no Rekor proof.
        let signing_key = SigningKey::from_bytes(&[13u8; 32]);
        let verifying_key = signing_key.verifying_key();
        let signer = SigstoreSigner {
            signing_key,
            verifying_key,
            cert_chain: FulcioCertChain {
                certificates: vec![vec![0xAA; 32]],
                pem: String::new(),
            },
            rekor_proof: None,
            principal: default_did_key_principal(&verifying_key),
        };

        assert_eq!(signer.algorithm(), Algorithm::EdDSA);
        // kid is 8-byte SHA-256 prefix of the pubkey — stable across
        // calls, tied to the ephemeral key.
        let expected_kid = &Sha256::digest(verifying_key.to_bytes())[..8];
        assert_eq!(signer.kid(), expected_kid.to_vec());
        assert_eq!(signer.kid().len(), 8);

        // sign() returns a 64-byte Ed25519 signature.
        let sig = signer.sign(b"hello").expect("sign");
        assert_eq!(sig.len(), 64);
    }

    #[test]
    fn additional_headers_carry_x5chain_and_rekor_when_present() {
        let signing_key = SigningKey::from_bytes(&[13u8; 32]);
        let verifying_key = signing_key.verifying_key();
        let der = vec![0xCA, 0xFE, 0xBA, 0xBE];
        let mut rekor_map = Vec::new();
        rekor_map.push((
            CborValue::Text("logID".to_string()),
            CborValue::Text("some-uuid".to_string()),
        ));

        // No proof → only x5chain header.
        let bare = SigstoreSigner {
            signing_key: signing_key.clone(),
            verifying_key,
            cert_chain: FulcioCertChain {
                certificates: vec![der.clone()],
                pem: String::new(),
            },
            rekor_proof: None,
            principal: default_did_key_principal(&verifying_key),
        };
        let hdrs = bare.additional_protected_headers();
        assert_eq!(hdrs.len(), 1);
        assert_eq!(hdrs[0].0, Label::Int(HEADER_LABEL_X5CHAIN));

        // With a proof → both entries, in order (x5chain first, so
        // FC-0006 evidence-lookup callers see the identity-binding
        // chain before the transparency-log anchor).
        let with_proof = SigstoreSigner {
            signing_key,
            verifying_key,
            cert_chain: FulcioCertChain {
                certificates: vec![der],
                pem: String::new(),
            },
            rekor_proof: Some(RekorProof {
                log_id: "some-uuid".to_string(),
                log_index: 42,
                integrated_time: 100,
                cbor: CborValue::Map(rekor_map),
            }),
            principal: default_did_key_principal(&verifying_key),
        };
        let hdrs = with_proof.additional_protected_headers();
        assert_eq!(hdrs.len(), 2);
        assert_eq!(hdrs[0].0, Label::Int(HEADER_LABEL_X5CHAIN));
        assert_eq!(hdrs[1].0, Label::Int(HEADER_LABEL_REKOR));
    }
}
