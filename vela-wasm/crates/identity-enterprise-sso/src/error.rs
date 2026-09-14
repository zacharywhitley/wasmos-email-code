//! Error taxonomy for the SAML adapter.
//!
//! Deliberately narrower than [`wasmos_auth::AuthError`] — this crate
//! surfaces provider-shaped failure modes; the routes map them to
//! `AuthError` (via `impl From<SamlAdapterError> for AuthError`) at the
//! boundary so the `wasmos:auth/identity` WIT surface stays uniform
//! across providers.

use thiserror::Error;
use wasmos_auth::AuthError;

/// Everything that can go wrong on the adapter side. `saml_rs` errors
/// funnel through `Saml(String)` — its `SamlError` is `#[non_exhaustive]`
/// so we don't try to enumerate its variants.
#[derive(Debug, Error)]
pub enum SamlAdapterError {
    /// The provided IdP metadata XML could not be parsed / trusted.
    #[error("IdP metadata invalid: {0}")]
    InvalidIdpMetadata(String),

    /// SP config (entity id / ACS URL / keypair) rejected by saml-rs.
    #[error("SP config invalid: {0}")]
    InvalidSpConfig(String),

    /// The AuthnRequest could not be constructed / signed.
    #[error("failed to mint AuthnRequest: {0}")]
    AuthnRequestFailed(String),

    /// The pending AuthnRequest referenced by the incoming
    /// `InResponseTo` was not found (cookie missing / expired / never
    /// issued by this SP). Mitigates response-replay across sessions.
    #[error("pending AuthnRequest not found (InResponseTo mismatch or expired)")]
    PendingNotFound,

    /// The assertion is unsigned but the config requires signatures.
    /// Emitted before saml-rs's own signature check so the fail-closed
    /// contract is honoured even when signature-check bypass is
    /// present.
    #[error("signature required but not present on {0}")]
    SignatureRequired(&'static str),

    /// saml-rs rejected the response — signature mismatch, audience
    /// mismatch, time-window violation, replay detected, etc. The
    /// diagnostic string is the mapped `SamlError` message.
    #[error("saml-rs rejected the response: {0}")]
    Saml(String),

    /// jwt-wasm bridge failure (encoding / decoding). Surfaced as
    /// [`AuthError::Internal`] downstream.
    #[error("jwt bridge failure: {0}")]
    JwtBridge(String),

    /// A cookie / query parameter we depend on was missing or
    /// malformed.
    #[error("malformed request: {0}")]
    MalformedRequest(String),

    /// [`wasmos_auth::SessionStore::insert`] returned an error. Bubble
    /// up so ops can see the concrete backend failure.
    #[error("session store insert failed: {0}")]
    SessionInsertFailed(String),

    /// The SLO route was hit on a provider whose config did not opt
    /// into SLO (`SamlConfig::with_slo_url` was never called). The
    /// route is only installed when SLO is on, so seeing this in
    /// production means the router state was mutated after boot; we
    /// treat it as `AuthError::ProviderUnavailable` at the boundary.
    #[error("SLO not enabled on provider {0:?}")]
    SloNotEnabled(String),

    /// saml-rs rejected the LogoutRequest — signature, replay,
    /// destination, or issuer mismatch. `SamlError`'s message is
    /// mapped verbatim.
    #[error("SAML LogoutRequest rejected: {0}")]
    SloRequestRejected(String),

    /// Failed to construct or sign a LogoutResponse. Bubbles up as
    /// `AuthError::Internal` at the boundary — the SAML XML pipeline
    /// itself refused to produce a signed response.
    #[error("failed to build LogoutResponse: {0}")]
    SloResponseBuild(String),

    /// The inbound SLO POST carried neither `SAMLRequest` (IdP-initiated
    /// LogoutRequest) nor `SAMLResponse` (SP-initiated finish path);
    /// we can't decide which SLO half to run.
    #[error("SLO POST body carried neither SAMLRequest nor SAMLResponse")]
    SloEndpointAmbiguous,

    /// SP-initiated SLO init hit `/slo/init` but the caller doesn't
    /// have a live session cookie — nothing to log out.
    #[error("SP-initiated SLO requires an authenticated session")]
    SloInitNoSession,

    /// `SamlProvider::sp.start_slo` failed — signature, binding, or
    /// endpoint mismatch. Surfaces as `AuthError::Internal` at the
    /// boundary.
    #[error("failed to mint SP-initiated LogoutRequest: {0}")]
    SloInitRequestBuild(String),

    /// The SP-initiated finish path received a `LogoutResponse` whose
    /// `InResponseTo` doesn't match any outstanding SP-initiated
    /// LogoutRequest. Either the request expired (past the outstanding
    /// TTL — default 5 minutes) or the IdP fabricated a response.
    /// Either way, the response is rejected.
    #[error("no outstanding SP-initiated SLO request matches the LogoutResponse")]
    SloOutstandingNotFound,

    /// `SamlProvider::sp.finish_slo` rejected the LogoutResponse —
    /// signature, status, or InResponseTo correlation failure. The
    /// diagnostic string is the mapped `SamlError` message.
    #[error("SAML LogoutResponse rejected: {0}")]
    SloResponseRejected(String),
}

impl From<SamlAdapterError> for AuthError {
    fn from(e: SamlAdapterError) -> Self {
        match e {
            SamlAdapterError::InvalidIdpMetadata(m) => AuthError::ProviderUnavailable(m),
            SamlAdapterError::InvalidSpConfig(m) => AuthError::Internal(m),
            SamlAdapterError::AuthnRequestFailed(m) => AuthError::Internal(m),
            SamlAdapterError::PendingNotFound => {
                AuthError::InvalidCredentials("pending AuthnRequest not found".into())
            }
            SamlAdapterError::SignatureRequired(what) => {
                AuthError::InvalidCredentials(format!("signature required but not present on {what}"))
            }
            SamlAdapterError::Saml(m) => AuthError::InvalidCredentials(m),
            SamlAdapterError::JwtBridge(m) => AuthError::Internal(format!("jwt bridge: {m}")),
            SamlAdapterError::MalformedRequest(m) => AuthError::InvalidCredentials(m),
            SamlAdapterError::SessionInsertFailed(m) => AuthError::Internal(m),
            SamlAdapterError::SloNotEnabled(name) => {
                AuthError::ProviderUnavailable(format!("SLO not enabled on provider {name}"))
            }
            SamlAdapterError::SloRequestRejected(m) => AuthError::InvalidCredentials(m),
            SamlAdapterError::SloResponseBuild(m) => {
                AuthError::Internal(format!("SLO response build: {m}"))
            }
            SamlAdapterError::SloEndpointAmbiguous => AuthError::InvalidCredentials(
                "SLO POST body carried neither SAMLRequest nor SAMLResponse".into(),
            ),
            SamlAdapterError::SloInitNoSession => AuthError::InvalidCredentials(
                "SP-initiated SLO requires an authenticated session".into(),
            ),
            SamlAdapterError::SloInitRequestBuild(m) => {
                AuthError::Internal(format!("SLO init request build: {m}"))
            }
            SamlAdapterError::SloOutstandingNotFound => AuthError::InvalidCredentials(
                "no outstanding SP-initiated SLO request matches the LogoutResponse".into(),
            ),
            SamlAdapterError::SloResponseRejected(m) => AuthError::InvalidCredentials(m),
        }
    }
}
