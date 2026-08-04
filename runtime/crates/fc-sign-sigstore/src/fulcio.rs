//! Fulcio v2 client.
//!
//! Exchanges an OIDC identity token + an ephemeral public key for a
//! short-lived X.509 certificate chain. The end-entity cert's
//! SubjectAlternativeName is the caller's OIDC identity as attested
//! by the OIDC issuer Fulcio trusts.
//!
//! Blocking-only. Uses `ureq` so the crate stays free of a tokio /
//! hyper stack for parity with the rest of the workspace's blocking-
//! HTTP surfaces (`fc-cli`, `fc-revocation`).
//!
//! Wire: POSTs to `/api/v2/signingCert` with the body shape defined
//! in the [Fulcio v2 spec][spec]. Uses `publicKeyRequest` with an
//! `EDDSA` key and a `proofOfPossession` — a raw Ed25519 signature
//! over the OIDC subject.
//!
//! [spec]: https://github.com/sigstore/fulcio/blob/main/fulcio.proto

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A parsed Fulcio-issued cert chain. `certificates[0]` is the
/// end-entity cert whose SAN carries the OIDC identity; subsequent
/// entries are intermediate CAs terminating in (but not including)
/// the Fulcio root.
///
/// Each entry is DER-encoded X.509 — the exact byte shape FC-0006's
/// `x5chain` evidence entry expects (a CBOR array of `bstr`).
#[derive(Debug, Clone)]
pub struct FulcioCertChain {
    /// Ordered DER-encoded certificates, end-entity first.
    pub certificates: Vec<Vec<u8>>,
    /// The concatenated PEM Fulcio returned. Kept for
    /// diagnostics / logging — the CBOR evidence entry uses
    /// [`FulcioCertChain::certificates`] instead.
    pub pem: String,
}

/// Blocking-HTTP client against a Fulcio v2 endpoint.
#[derive(Debug, Clone)]
pub struct FulcioClient {
    base_url: String,
    agent: ureq::Agent,
}

impl FulcioClient {
    /// Construct a client pinned to `base_url` (e.g.
    /// `https://fulcio.sigstore.dev`). Trailing slashes are
    /// tolerated. The client uses the process-default TLS trust
    /// store.
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            agent: ureq::AgentBuilder::new().build(),
        }
    }

    /// POST an ephemeral public key + OIDC identity token to Fulcio
    /// and return the issued cert chain.
    ///
    /// `oidc_token` is the raw JWT the caller obtained from whatever
    /// OIDC issuer their Fulcio instance trusts.
    ///
    /// `ed25519_public_key` is the 32-byte raw Ed25519 public key.
    ///
    /// `proof_of_possession` is a raw Ed25519 signature under the
    /// paired private key over `oidc_subject` (the JWT `sub` claim).
    /// Fulcio uses this to prove the requester actually controls the
    /// private key that pairs with the submitted public key.
    ///
    /// `oidc_subject` is the JWT subject string, which the caller
    /// extracts from the token before calling this method.
    pub fn issue_cert(
        &self,
        oidc_token: &str,
        ed25519_public_key: &[u8; 32],
        proof_of_possession: &[u8],
        oidc_subject: &str,
    ) -> Result<FulcioCertChain, FulcioError> {
        // The v2 API takes a public key request and a proof-of-
        // possession. The `publicKey.content` field carries the raw
        // key material as base64 (not PEM — Fulcio accepts either but
        // raw is unambiguous for Ed25519).
        let body = SigningCertificateRequest {
            credentials: Credentials {
                oidc_identity_token: oidc_token.to_string(),
            },
            public_key_request: PublicKeyRequest {
                public_key: PublicKey {
                    algorithm: "ED25519".to_string(),
                    content: STANDARD.encode(ed25519_public_key),
                },
                proof_of_possession: STANDARD.encode(proof_of_possession),
                oidc_subject: oidc_subject.to_string(),
            },
        };

        let url = format!("{}/api/v2/signingCert", self.base_url);
        let response = self
            .agent
            .post(&url)
            .set("Content-Type", "application/json")
            .send_json(serde_json::to_value(&body)?)
            .map_err(|e| FulcioError::Transport(e.to_string()))?;

        let parsed: SigningCertificateResponse = response
            .into_json()
            .map_err(|e| FulcioError::Body(e.to_string()))?;

        parse_cert_chain(&parsed)
    }
}

/// Errors from [`FulcioClient::issue_cert`] and PEM parsing.
#[derive(Debug, Error)]
pub enum FulcioError {
    /// The HTTP transport failed (DNS, TLS, connection refused,
    /// non-2xx status, etc.). The wrapped string is `ureq`'s own
    /// display.
    #[error("fulcio transport: {0}")]
    Transport(String),

    /// The response body was not valid JSON, or did not match
    /// [`SigningCertificateResponse`]'s shape.
    #[error("fulcio response body: {0}")]
    Body(String),

    /// The certificate chain payload was neither a
    /// `signedCertificateEmbeddedSct` nor a
    /// `signedCertificateDetachedSct` object — Fulcio always sets
    /// exactly one.
    #[error("fulcio response carried neither embedded nor detached SCT variant")]
    MissingCertChain,

    /// A PEM block inside the returned chain did not parse.
    #[error("pem decode: {0}")]
    Pem(String),

    /// A serde-json failure while building or parsing the request /
    /// response body.
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

// ---- wire types ----------------------------------------------------

#[derive(Debug, Serialize)]
struct SigningCertificateRequest {
    credentials: Credentials,
    #[serde(rename = "publicKeyRequest")]
    public_key_request: PublicKeyRequest,
}

#[derive(Debug, Serialize)]
struct Credentials {
    #[serde(rename = "oidcIdentityToken")]
    oidc_identity_token: String,
}

#[derive(Debug, Serialize)]
struct PublicKeyRequest {
    #[serde(rename = "publicKey")]
    public_key: PublicKey,
    #[serde(rename = "proofOfPossession")]
    proof_of_possession: String,
    // `oidcSubject` is not part of the pb — it goes on the wire only
    // in the SDK convenience wrapper. We keep it for parity with
    // sigstore-go / cosign; Fulcio ignores unknown fields.
    #[serde(rename = "oidcSubject", skip_serializing_if = "String::is_empty")]
    oidc_subject: String,
}

#[derive(Debug, Serialize)]
struct PublicKey {
    algorithm: String,
    content: String,
}

/// Fulcio's SigningCertificateResponse. It carries exactly one of
/// the two variants — SCT can be embedded in the cert as an X.509
/// extension, or detached and returned alongside.
#[derive(Debug, Deserialize)]
struct SigningCertificateResponse {
    #[serde(
        rename = "signedCertificateEmbeddedSct",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    embedded: Option<SignedCertificateEmbeddedSct>,

    #[serde(
        rename = "signedCertificateDetachedSct",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    detached: Option<SignedCertificateDetachedSct>,
}

#[derive(Debug, Deserialize)]
struct SignedCertificateEmbeddedSct {
    chain: CertificateChain,
}

#[derive(Debug, Deserialize)]
struct SignedCertificateDetachedSct {
    chain: CertificateChain,
    // signedCertificateTimestamp is base64 — currently ignored; a
    // Stage-2 verifier can consume it via the `x5chain` X.509
    // extension when the SCT is embedded, and detached SCT is rarely
    // used with modern Fulcio deployments.
}

#[derive(Debug, Deserialize)]
struct CertificateChain {
    certificates: Vec<String>,
}

// ---- helpers -------------------------------------------------------

fn parse_cert_chain(
    response: &SigningCertificateResponse,
) -> Result<FulcioCertChain, FulcioError> {
    let chain = response
        .embedded
        .as_ref()
        .map(|s| &s.chain)
        .or_else(|| response.detached.as_ref().map(|s| &s.chain))
        .ok_or(FulcioError::MissingCertChain)?;

    let mut certificates = Vec::with_capacity(chain.certificates.len());
    let mut pem = String::new();
    for pem_str in &chain.certificates {
        // Each string is a single PEM block ("-----BEGIN
        // CERTIFICATE-----\n..."). `pem::parse` returns the DER
        // contents; that's what the x5chain evidence entry needs.
        let block = pem::parse(pem_str.as_bytes())
            .map_err(|e| FulcioError::Pem(e.to_string()))?;
        certificates.push(block.contents().to_vec());
        pem.push_str(pem_str);
        if !pem_str.ends_with('\n') {
            pem.push('\n');
        }
    }

    if certificates.is_empty() {
        return Err(FulcioError::MissingCertChain);
    }

    Ok(FulcioCertChain { certificates, pem })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic PEM cert Fulcio might return. Content is
    /// irrelevant — we only need `pem::parse` to accept it and the
    /// resulting DER bytes to round-trip.
    fn dummy_pem_cert(seed: u8) -> String {
        // A valid but empty PEM block is fine — pem::parse doesn't
        // validate X.509, only the framing.
        let body = STANDARD.encode([seed; 32]);
        format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n")
    }

    #[test]
    fn parses_embedded_sct_chain() {
        let response = SigningCertificateResponse {
            embedded: Some(SignedCertificateEmbeddedSct {
                chain: CertificateChain {
                    certificates: vec![dummy_pem_cert(0xAA), dummy_pem_cert(0xBB)],
                },
            }),
            detached: None,
        };
        let chain = parse_cert_chain(&response).expect("parse");
        assert_eq!(chain.certificates.len(), 2);
        assert_eq!(chain.certificates[0], [0xAA; 32]);
        assert_eq!(chain.certificates[1], [0xBB; 32]);
    }

    #[test]
    fn parses_detached_sct_chain() {
        let response = SigningCertificateResponse {
            embedded: None,
            detached: Some(SignedCertificateDetachedSct {
                chain: CertificateChain {
                    certificates: vec![dummy_pem_cert(0xCC)],
                },
            }),
        };
        let chain = parse_cert_chain(&response).expect("parse");
        assert_eq!(chain.certificates.len(), 1);
        assert_eq!(chain.certificates[0], [0xCC; 32]);
    }

    #[test]
    fn missing_chain_errors() {
        let response = SigningCertificateResponse {
            embedded: None,
            detached: None,
        };
        match parse_cert_chain(&response) {
            Err(FulcioError::MissingCertChain) => {}
            other => panic!("expected MissingCertChain, got {other:?}"),
        }
    }

    #[test]
    fn client_posts_to_fulcio_v2_and_returns_chain() {
        // Loopback mock: one POST to /api/v2/signingCert returns a
        // two-cert chain. The client must reach the mock server,
        // send a well-formed JSON body, and parse the response into
        // a FulcioCertChain with the expected DER bytes.
        let mut server = mockito::Server::new();
        let response_body = serde_json::json!({
            "signedCertificateEmbeddedSct": {
                "chain": {
                    "certificates": [dummy_pem_cert(0x11), dummy_pem_cert(0x22)]
                }
            }
        });

        let mock = server
            .mock("POST", "/api/v2/signingCert")
            .match_header("content-type", "application/json")
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(response_body.to_string())
            .create();

        let client = FulcioClient::new(server.url());
        let chain = client
            .issue_cert(
                "fake-oidc-jwt",
                &[0u8; 32],
                &[0u8; 64],
                "user@example.com",
            )
            .expect("issue_cert");

        mock.assert();
        assert_eq!(chain.certificates.len(), 2);
        assert_eq!(chain.certificates[0], [0x11; 32]);
        assert_eq!(chain.certificates[1], [0x22; 32]);
    }
}
