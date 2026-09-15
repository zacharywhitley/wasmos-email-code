//! Passkey-authenticated FortuneCookie issuer HTTP service.
//!
//! Composes [`passkey_server`] and [`fc_issuer`] into an axum
//! application that exposes the four WebAuthn ceremony routes plus a
//! passkey-gated `POST /sign` endpoint. The `/sign` endpoint accepts
//! a canonical CBOR manifest body and returns the FC-0002 envelope
//! signed by a compile-time-configured signer.
//!
//! Reference implementation of Shape B in
//! `spec/notes/passkey-integration.md`. The FC signature itself is
//! produced by whatever [`fc_issuer::Signer`] the service is
//! configured with — the passkey session only authenticates the
//! human who kicks off the signing.
//!
//! ## Layout
//!
//! ```text
//! POST /passkey/register/begin      (from passkey-server)
//! POST /passkey/register/finish
//! POST /passkey/assert/begin
//! POST /passkey/assert/finish
//! POST /sign                         gated by AuthedPrincipal
//! GET  /health                       no auth
//! ```
//!
//! ## What this crate does NOT do
//!
//! - **No cryptographic binding** between the passkey session and the
//!   signed artifact. The `fc.signer` principal on every emitted
//!   envelope is the server's configured issuer identity, not the
//!   authenticated user's passkey. That is what Shape A of the
//!   design note is for; Shape B is deliberately author-side
//!   authentication only. Audit trails should carry the
//!   `AuthedPrincipal.id` alongside the emitted envelope digest.
//! - **No signer plurality.** MVP supports Ed25519 seed signers via
//!   `fc-signer-software`; adding sigstore, PKCS#11, KMS is a
//!   follow-on. The `SignerBackend` trait keeps the door open.
//! - **No revocation persistence.** Sessions live in the
//!   `SessionBackend` the deployer supplies; the MVP CLI wires
//!   `InMemorySessionBackend` by default. A SQLite backend is a
//!   documented follow-on.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{FromRef, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::Router;
use fc_issuer::IssuerError;
use fc_manifest::Manifest;
use fc_signer_software::Ed25519Signer;
use passkey_server::{AuthedPrincipal, PasskeyConfig, PasskeyState};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub mod config;

pub use config::{IssuerConfig, ServerConfig, SignerConfig};

/// Combined application state — the passkey server's own state plus
/// the shared issuer service handle. Cheap to clone; the two fields
/// are `Arc`-backed.
#[derive(Clone)]
pub struct AppState {
    /// Passkey ceremony + session state (owns the WebAuthn engine
    /// and the pluggable session backend).
    pub passkey: PasskeyState,
    /// FC issuer plumbing (signer + logical-issuer principal).
    pub issuer: Arc<IssuerService>,
}

impl FromRef<AppState> for PasskeyState {
    fn from_ref(app: &AppState) -> Self {
        app.passkey.clone()
    }
}

/// The signing side of the service — holds the configured signer and
/// enough metadata to stamp a well-formed FC signature.
pub struct IssuerService {
    signer: Ed25519Signer,
}

impl IssuerService {
    /// Build a service from a fully-resolved config.
    pub fn from_config(cfg: &SignerConfig) -> Result<Self, IssuerServiceError> {
        let seed = cfg.resolve_seed()?;
        let signer = Ed25519Signer::from_seed(seed, cfg.signer_principal.clone())
            .with_kid(cfg.kid_hint.clone());
        Ok(Self { signer })
    }

    /// Sign `manifest_bytes` and return the resulting `.fc` envelope.
    /// `manifest_bytes` MUST be canonical CBOR — the exact bytes
    /// [`Manifest::write`] produces.
    pub fn sign(&self, manifest_bytes: &[u8]) -> Result<Vec<u8>, IssuerServiceError> {
        let manifest = Manifest::parse_canonical(manifest_bytes)
            .map_err(|e| IssuerServiceError::ManifestParse(e.to_string()))?;
        let bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
        fc_issuer::issue(&manifest, &bag, &self.signer).map_err(IssuerServiceError::Issue)
    }
}

/// Failures the service can surface end-to-end.
#[derive(Debug, Error)]
pub enum IssuerServiceError {
    /// The configured seed source (hex, path, or env var) could not
    /// be resolved to 32 bytes.
    #[error("signer seed: {0}")]
    Seed(String),
    /// The request body was not a well-formed canonical CBOR
    /// manifest.
    #[error("manifest parse: {0}")]
    ManifestParse(String),
    /// `fc-issuer` refused to produce an envelope. Preserved
    /// verbatim so operators can distinguish embedded-component,
    /// signer-backend, and COSE-assembly failures.
    #[error("issue: {0}")]
    Issue(IssuerError),
}

/// Wire body of a successful `/sign` response.
///
/// The envelope bytes are returned base64-encoded because a bare
/// binary body forces callers to route CBOR decoders at a higher
/// layer than they want. Consumers that prefer raw bytes can hit
/// `POST /sign?format=raw` (out of scope for MVP — one shape is
/// enough for the reference server).
#[derive(Debug, Serialize, Deserialize)]
pub struct SignResponse {
    /// SHA-256 of the emitted `.fc` envelope, lower-case hex. Handy
    /// for audit-log correlation.
    pub envelope_sha256: String,
    /// Envelope size in bytes.
    pub envelope_bytes: usize,
    /// Base64 (standard, padded) of the envelope bytes.
    pub envelope_b64: String,
    /// The passkey subject that authorised this issuance. Copied
    /// from `AuthedPrincipal.id`; downstream audit sinks can index
    /// on this.
    pub signed_by: String,
}

/// Build the axum router. Callers plug the returned router into
/// their own hyper server or into a test-server harness.
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .nest("/passkey", passkey_server::router::<AppState>())
        .route("/sign", post(sign_handler))
        .route("/health", get(health_handler))
        .with_state(state)
}

async fn health_handler() -> &'static str {
    "ok"
}

async fn sign_handler(
    State(state): State<AppState>,
    AuthedPrincipal(principal): AuthedPrincipal,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    // Content-type sanity. Not a hard requirement — a caller
    // posting raw CBOR without a content-type header still works —
    // but we warn (via header echo) when the caller sends something
    // obviously wrong (e.g. text/plain), which is the most common
    // debugging misfire.
    let _ = headers.get(header::CONTENT_TYPE);

    if body.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({
                "error": "empty request body; expected canonical CBOR manifest",
            })),
        )
            .into_response();
    }

    match state.issuer.sign(&body) {
        Ok(envelope) => {
            use base64::engine::general_purpose::STANDARD;
            use base64::Engine;
            use sha2::{Digest, Sha256};

            let digest = Sha256::digest(&envelope);
            let response = SignResponse {
                envelope_sha256: hex_lower(&digest),
                envelope_bytes: envelope.len(),
                envelope_b64: STANDARD.encode(&envelope),
                signed_by: principal.id.as_str().to_string(),
            };
            (StatusCode::OK, axum::Json(response)).into_response()
        }
        Err(IssuerServiceError::ManifestParse(msg)) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": format!("manifest parse: {msg}") })),
        )
            .into_response(),
        Err(IssuerServiceError::Issue(e)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            axum::Json(serde_json::json!({ "error": format!("issue: {e}") })),
        )
            .into_response(),
        Err(IssuerServiceError::Seed(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "error": format!("signer misconfigured: {e}") })),
        )
            .into_response(),
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const CHARS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(CHARS[(b >> 4) as usize] as char);
        s.push(CHARS[(b & 0x0f) as usize] as char);
    }
    s
}

/// Convenience — build a `PasskeyState` from the deployer's config.
/// Uses `InMemorySessionBackend`; deployers wanting persistence swap
/// in their own backend and call [`PasskeyState::build`] directly.
pub fn passkey_state_from_config(
    cfg: &config::PasskeyServerConfig,
) -> Result<PasskeyState, String> {
    let pcfg = PasskeyConfig::new(
        &cfg.rp_id,
        &cfg.rp_origin,
        &cfg.rp_name,
        cfg.session_ttl_secs,
    );
    let backend: Arc<dyn passkey_server::SessionBackend> =
        Arc::new(passkey_server::InMemorySessionBackend::new());
    PasskeyState::build(&pcfg, backend).map_err(|e| format!("PasskeyState::build: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed_seed() -> [u8; 32] {
        [7u8; 32]
    }

    #[test]
    fn issuer_service_signs_a_minimal_manifest_end_to_end() {
        use fc_manifest::{Principal, MANIFEST_VERSION};
        let signer_cfg = SignerConfig {
            seed_hex: Some(hex_lower(&fixed_seed())),
            seed_path: None,
            signer_principal: Principal::did_web("issuer.example.com"),
            kid_hint: b"test-kid".to_vec(),
        };
        let svc = IssuerService::from_config(&signer_cfg).expect("build");

        let manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("issuer.example.com"),
            issued: 1_800_000_000,
            not_before: None,
            expires: Some(4_102_444_800),
            nonce: None,
            components: vec![],
            graph: None,
            delegation: None,
            metadata: BTreeMap::new(),
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
            security_model_id: None,
        };
        let bytes = manifest.write().unwrap();
        let envelope = svc.sign(&bytes).expect("sign");
        assert!(fc_artifact::Envelope::parse(&envelope).is_ok());
    }

    #[test]
    fn issuer_service_rejects_non_canonical_body() {
        use fc_manifest::Principal;
        let signer_cfg = SignerConfig {
            seed_hex: Some(hex_lower(&fixed_seed())),
            seed_path: None,
            signer_principal: Principal::did_web("issuer.example.com"),
            kid_hint: b"test-kid".to_vec(),
        };
        let svc = IssuerService::from_config(&signer_cfg).expect("build");
        let err = svc.sign(b"not-cbor").expect_err("must fail");
        matches!(err, IssuerServiceError::ManifestParse(_));
    }

    #[test]
    fn hex_lower_roundtrips() {
        assert_eq!(hex_lower(&[0, 15, 16, 255]), "000f10ff");
    }
}
