//! Rekor v1 client — HashedRekord submissions and inclusion proofs.
//!
//! Submits a `hashedrekord@0.0.1` entry containing:
//!   - the SHA-256 digest of the canonical FC manifest bytes
//!   - the signature produced by the ephemeral Ed25519 key over that
//!     digest (a *separate* signature from the FC COSE_Sign signature)
//!   - the ephemeral public key, PEM-encoded
//!
//! Returns the resulting inclusion proof shaped into a CBOR envelope
//! suitable for FC-0006's `rekor-inclusion` evidence entry (private
//! COSE label -65537).
//!
//! Design note: the FC COSE_Sign signature covers the protected
//! header, which includes any `rekor-inclusion` evidence. That means
//! the Rekor proof must exist *before* the FC signature is computed.
//! We achieve that by submitting a HashedRekord over the canonical
//! manifest digest (which is stable before FC signing) using a
//! separate signature from the same ephemeral key. The FC signature
//! is a second, independent signature over the same manifest by the
//! same key, framed inside COSE_Sign.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ciborium::value::Value as CborValue;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A Rekor inclusion proof rendered as an FC-0006 evidence payload.
///
/// The `cbor` field is a canonically-encoded CBOR map suitable for
/// direct attachment to a COSE protected-header entry at label
/// `HEADER_LABEL_REKOR`.
#[derive(Debug, Clone)]
pub struct RekorProof {
    /// UUID of the Rekor log entry.
    pub log_id: String,
    /// Log index of the entry (u64, but Rekor returns it JSON-encoded).
    pub log_index: i64,
    /// Wall-clock time Rekor stamped the entry (RFC 3339 string).
    pub integrated_time: i64,
    /// The full CBOR-encoded evidence blob to place at COSE label
    /// [`fc_signature::HEADER_LABEL_REKOR`]. Structure:
    /// `{ "logID": tstr, "logIndex": int, "integratedTime": int,
    ///   "body": bstr, "inclusionProof": {...} }`.
    ///
    /// Payload semantics are defined by the Rekor deployment
    /// (FC-0006 §Registered evidence labels).
    pub cbor: CborValue,
}

/// Blocking-HTTP client against a Rekor v1 endpoint.
#[derive(Debug, Clone)]
pub struct RekorClient {
    base_url: String,
    agent: ureq::Agent,
}

impl RekorClient {
    /// Construct a client pinned to `base_url` (e.g.
    /// `https://rekor.sigstore.dev`).
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            agent: ureq::AgentBuilder::new().build(),
        }
    }

    /// Submit a hashedrekord entry covering `manifest_sha256`, signed
    /// by the ephemeral Ed25519 key whose public counterpart is
    /// `ed25519_public_key_pem`. `signature_over_digest` is the raw
    /// Ed25519 signature (64 bytes) of `manifest_sha256`.
    pub fn submit_hashedrekord(
        &self,
        manifest_sha256: &[u8; 32],
        signature_over_digest: &[u8],
        ed25519_public_key_pem: &str,
    ) -> Result<RekorProof, RekorError> {
        let proposal = HashedRekord {
            api_version: "0.0.1".to_string(),
            kind: "hashedrekord".to_string(),
            spec: HashedRekordSpec {
                data: DataSpec {
                    hash: HashSpec {
                        algorithm: "sha256".to_string(),
                        value: hex::encode(manifest_sha256),
                    },
                },
                signature: SignatureSpec {
                    content: STANDARD.encode(signature_over_digest),
                    public_key: PublicKeySpec {
                        content: STANDARD.encode(ed25519_public_key_pem.as_bytes()),
                    },
                },
            },
        };

        let url = format!("{}/api/v1/log/entries", self.base_url);
        let response = self
            .agent
            .post(&url)
            .set("Content-Type", "application/json")
            .send_json(serde_json::to_value(&proposal)?)
            .map_err(|e| RekorError::Transport(e.to_string()))?;

        // Rekor returns { "<log-uuid>": { logID, logIndex,
        // integratedTime, body, verification: { inclusionProof: {…} }
        // } }. Deserialize into a serde_json::Map, take the sole
        // entry.
        let raw: serde_json::Value = response
            .into_json()
            .map_err(|e| RekorError::Body(e.to_string()))?;

        let map = raw
            .as_object()
            .ok_or_else(|| RekorError::Body("expected object".to_string()))?;
        let (uuid, entry) = map
            .iter()
            .next()
            .ok_or_else(|| RekorError::Body("empty log-entries response".to_string()))?;

        let parsed: LogEntry = serde_json::from_value(entry.clone())
            .map_err(|e| RekorError::Body(format!("log entry shape: {e}")))?;

        Ok(RekorProof {
            log_id: uuid.clone(),
            log_index: parsed.log_index,
            integrated_time: parsed.integrated_time,
            cbor: build_cbor_evidence(uuid, &parsed),
        })
    }
}

/// Errors from [`RekorClient::submit_hashedrekord`].
#[derive(Debug, Error)]
pub enum RekorError {
    /// The HTTP transport failed.
    #[error("rekor transport: {0}")]
    Transport(String),

    /// The response body was not JSON, or did not match the
    /// [`LogEntry`] shape.
    #[error("rekor response body: {0}")]
    Body(String),

    /// Serde-json failure building the request body.
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

// ---- wire types ----------------------------------------------------

#[derive(Debug, Serialize)]
struct HashedRekord {
    #[serde(rename = "apiVersion")]
    api_version: String,
    kind: String,
    spec: HashedRekordSpec,
}

#[derive(Debug, Serialize)]
struct HashedRekordSpec {
    data: DataSpec,
    signature: SignatureSpec,
}

#[derive(Debug, Serialize)]
struct DataSpec {
    hash: HashSpec,
}

#[derive(Debug, Serialize)]
struct HashSpec {
    algorithm: String,
    value: String,
}

#[derive(Debug, Serialize)]
struct SignatureSpec {
    content: String,
    #[serde(rename = "publicKey")]
    public_key: PublicKeySpec,
}

#[derive(Debug, Serialize)]
struct PublicKeySpec {
    content: String,
}

#[derive(Debug, Deserialize)]
struct LogEntry {
    #[serde(rename = "logIndex")]
    log_index: i64,
    #[serde(rename = "integratedTime")]
    integrated_time: i64,
    body: String,
    #[serde(default)]
    verification: Option<Verification>,
}

#[derive(Debug, Deserialize)]
struct Verification {
    #[serde(rename = "inclusionProof", default)]
    inclusion_proof: Option<InclusionProof>,
}

#[derive(Debug, Deserialize, Clone)]
struct InclusionProof {
    #[serde(rename = "logIndex")]
    log_index: i64,
    #[serde(rename = "treeSize")]
    tree_size: i64,
    #[serde(rename = "rootHash")]
    root_hash: String,
    hashes: Vec<String>,
    #[serde(rename = "checkpoint", default)]
    checkpoint: Option<String>,
}

// ---- CBOR shaping --------------------------------------------------

fn build_cbor_evidence(uuid: &str, entry: &LogEntry) -> CborValue {
    let mut map: Vec<(CborValue, CborValue)> = vec![
        (
            CborValue::Text("logID".to_string()),
            CborValue::Text(uuid.to_string()),
        ),
        (
            CborValue::Text("logIndex".to_string()),
            CborValue::Integer(entry.log_index.into()),
        ),
        (
            CborValue::Text("integratedTime".to_string()),
            CborValue::Integer(entry.integrated_time.into()),
        ),
        (
            CborValue::Text("body".to_string()),
            CborValue::Bytes(entry.body.as_bytes().to_vec()),
        ),
    ];

    if let Some(v) = &entry.verification {
        if let Some(p) = &v.inclusion_proof {
            map.push((
                CborValue::Text("inclusionProof".to_string()),
                inclusion_proof_to_cbor(p),
            ));
        }
    }

    CborValue::Map(map)
}

fn inclusion_proof_to_cbor(p: &InclusionProof) -> CborValue {
    let mut entries: Vec<(CborValue, CborValue)> = vec![
        (
            CborValue::Text("logIndex".to_string()),
            CborValue::Integer(p.log_index.into()),
        ),
        (
            CborValue::Text("treeSize".to_string()),
            CborValue::Integer(p.tree_size.into()),
        ),
        (
            CborValue::Text("rootHash".to_string()),
            CborValue::Text(p.root_hash.clone()),
        ),
        (
            CborValue::Text("hashes".to_string()),
            CborValue::Array(
                p.hashes
                    .iter()
                    .map(|h| CborValue::Text(h.clone()))
                    .collect(),
            ),
        ),
    ];
    if let Some(cp) = &p.checkpoint {
        entries.push((
            CborValue::Text("checkpoint".to_string()),
            CborValue::Text(cp.clone()),
        ));
    }
    CborValue::Map(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_log_entry_body(uuid: &str) -> serde_json::Value {
        serde_json::json!({
            uuid: {
                "logIndex": 12345,
                "integratedTime": 1_700_000_000,
                "body": "eyJmYWtlIjoiYm9keSJ9",
                "verification": {
                    "inclusionProof": {
                        "logIndex": 12345,
                        "treeSize": 20000,
                        "rootHash": "abcd1234",
                        "hashes": ["hash1", "hash2"],
                        "checkpoint": "sig-line-here"
                    }
                }
            }
        })
    }

    #[test]
    fn submit_hashedrekord_parses_response_and_builds_cbor_evidence() {
        let uuid = "24296fb24b8ad77a1234567890abcdef1234567890abcdef1234567890abcdef";
        let mut server = mockito::Server::new();
        let mock = server
            .mock("POST", "/api/v1/log/entries")
            .match_header("content-type", "application/json")
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(mock_log_entry_body(uuid).to_string())
            .create();

        let client = RekorClient::new(server.url());
        let proof = client
            .submit_hashedrekord(
                &[0x42u8; 32],
                &[0x88u8; 64],
                "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA\n-----END PUBLIC KEY-----\n",
            )
            .expect("submit");

        mock.assert();
        assert_eq!(proof.log_id, uuid);
        assert_eq!(proof.log_index, 12345);
        assert_eq!(proof.integrated_time, 1_700_000_000);

        // Round-trip the CBOR value: it must contain the logID and
        // an inclusionProof map with our root hash.
        let map = match &proof.cbor {
            CborValue::Map(m) => m,
            other => panic!("expected map, got {other:?}"),
        };
        let log_id = map
            .iter()
            .find(|(k, _)| matches!(k, CborValue::Text(t) if t == "logID"))
            .map(|(_, v)| v);
        assert_eq!(log_id, Some(&CborValue::Text(uuid.to_string())));

        let ip = map
            .iter()
            .find(|(k, _)| matches!(k, CborValue::Text(t) if t == "inclusionProof"))
            .map(|(_, v)| v)
            .expect("inclusionProof");
        let ip_map = match ip {
            CborValue::Map(m) => m,
            other => panic!("expected map, got {other:?}"),
        };
        let root = ip_map
            .iter()
            .find(|(k, _)| matches!(k, CborValue::Text(t) if t == "rootHash"))
            .map(|(_, v)| v);
        assert_eq!(root, Some(&CborValue::Text("abcd1234".to_string())));
    }

    #[test]
    fn missing_verification_still_yields_cbor_without_inclusion_proof() {
        // Some Rekor deployments queue signing and return an entry
        // without verification. We should still surface the log id
        // + body, just without an inclusionProof key in the CBOR
        // envelope.
        let uuid = "no-verify-uuid";
        let body = serde_json::json!({
            uuid: {
                "logIndex": 1,
                "integratedTime": 100,
                "body": "eA=="
            }
        });
        let mut server = mockito::Server::new();
        let mock = server
            .mock("POST", "/api/v1/log/entries")
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(body.to_string())
            .create();

        let client = RekorClient::new(server.url());
        let proof = client
            .submit_hashedrekord(&[0u8; 32], &[0u8; 64], "pem")
            .expect("submit");
        mock.assert();

        let map = match &proof.cbor {
            CborValue::Map(m) => m,
            other => panic!("expected map, got {other:?}"),
        };
        // logID / logIndex / integratedTime / body — no inclusionProof.
        let has_ip = map
            .iter()
            .any(|(k, _)| matches!(k, CborValue::Text(t) if t == "inclusionProof"));
        assert!(
            !has_ip,
            "must not synthesise inclusionProof when the response lacks one"
        );
    }
}
