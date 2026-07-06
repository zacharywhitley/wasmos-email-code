//! Host-side async `WebauthnBroker` — the runtime-consumed trait.
//!
//! Mirrors the shape of `v86-component::host_service::wit_boundary::WebauthnBroker`
//! but *async*, because the UserConsent path awaits a browser round trip.
//! The dispatch logic in [`MachineWebauthnBroker`] selects the mode from the
//! machine's `CapabilityManifest.webauthn` grants.

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use webmachine_types::capability::{CapabilityManifest, WebauthnMode};

use crate::device_key::{DeviceAssertion, DeviceKeyBroker};
use crate::user_consent::UserConsentClient;

/// Assert request — same JSON shape as the wit-boundary AssertRequest so a
/// wit-bindgen host adapter can hand it straight through.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssertRequest {
    pub relying_party: String,
    /// 32-byte challenge, base64url-encoded.
    pub challenge: String,
    /// The Origin that clientDataJSON must carry — for DeviceKey mode the
    /// broker emits this verbatim, for UserConsent the browser enforces it.
    pub origin: String,
    /// Session id of the principal that admitted this machine — needed to
    /// route UserConsent prompts to the right browser tabs.
    pub session_id: String,
    /// Machine id — needed for DeviceKey per-machine credential isolation
    /// and for the UserConsent prompt UI.
    pub machine_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DelegatedAssertion {
    pub credential_id: String,
    pub signature: String,
    pub client_data_json: String,
    pub authenticator_data: String,
    pub issued_at_ms: u64,
}

impl From<DeviceAssertion> for DelegatedAssertion {
    fn from(d: DeviceAssertion) -> Self {
        Self {
            credential_id: d.credential_id,
            signature: d.signature,
            client_data_json: d.client_data_json,
            authenticator_data: d.authenticator_data,
            issued_at_ms: d.issued_at_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WebauthnError {
    RelyingPartyNotAllowed { relying_party: String },
    NoCredential { relying_party: String },
    NoLiveBrowser,
    UserDeclined,
    Timeout,
    SessionRevoked { session_id: String },
    BrokerError { detail: String },
}

impl std::fmt::Display for WebauthnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RelyingPartyNotAllowed { relying_party } =>
                write!(f, "relying party not allowed: {}", relying_party),
            Self::NoCredential { relying_party } =>
                write!(f, "no credential for relying party: {}", relying_party),
            Self::NoLiveBrowser =>
                write!(f, "no live browser attached to this session"),
            Self::UserDeclined => write!(f, "user declined consent"),
            Self::Timeout => write!(f, "consent timed out"),
            Self::SessionRevoked { session_id } =>
                write!(f, "session revoked: {}", session_id),
            Self::BrokerError { detail } => write!(f, "broker error: {}", detail),
        }
    }
}

impl std::error::Error for WebauthnError {}

/// Host-side broker trait — async because the UserConsent path awaits a
/// browser round trip. Implementations must be Send + Sync (they live in
/// `Arc<dyn HostWebauthnBroker>` alongside the cell that consumes them).
#[async_trait]
pub trait HostWebauthnBroker: Send + Sync {
    async fn assert(&self, req: &AssertRequest, now_ms: u64) -> Result<DelegatedAssertion, WebauthnError>;
}

/// The concrete dispatcher execd hands to a cell.
///
/// Reads the machine's manifest grants and routes each `assert()` to the
/// broker matching that grant's mode. A missing grant for the requested
/// relying party fails with `RelyingPartyNotAllowed` — the policy check
/// lives here, not in either sub-broker.
pub struct MachineWebauthnBroker {
    manifest: Arc<CapabilityManifest>,
    device_key: Arc<DeviceKeyBroker>,
    user_consent: Arc<dyn UserConsentClient>,
}

impl MachineWebauthnBroker {
    pub fn new(
        manifest: Arc<CapabilityManifest>,
        device_key: Arc<DeviceKeyBroker>,
        user_consent: Arc<dyn UserConsentClient>,
    ) -> Self {
        Self { manifest, device_key, user_consent }
    }
}

#[async_trait]
impl HostWebauthnBroker for MachineWebauthnBroker {
    async fn assert(&self, req: &AssertRequest, now_ms: u64) -> Result<DelegatedAssertion, WebauthnError> {
        let grant = self.manifest.can_webauthn(&req.relying_party).ok_or_else(|| {
            WebauthnError::RelyingPartyNotAllowed { relying_party: req.relying_party.clone() }
        })?;
        match grant.mode {
            WebauthnMode::DeviceKey => {
                let d = self.device_key
                    .assert(&req.machine_id, &req.relying_party, &req.origin, &req.challenge, now_ms)
                    .map_err(|e| WebauthnError::BrokerError { detail: e.to_string() })?;
                Ok(d.into())
            }
            WebauthnMode::UserConsent => {
                self.user_consent
                    .request(req, &grant.allowed_origins)
                    .await
                    .map_err(WebauthnError::from)
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use webmachine_types::capability::{
        CapabilityManifest, CredentialSource, WebauthnGrant, WebauthnMode,
    };

    use crate::user_consent::UserConsentError;

    #[derive(Default)]
    struct StubUserConsent;

    #[async_trait]
    impl UserConsentClient for StubUserConsent {
        async fn request(
            &self,
            _req: &AssertRequest,
            _allowed_origins: &[String],
        ) -> Result<DelegatedAssertion, UserConsentError> {
            Err(UserConsentError::NoLiveBrowser)
        }
    }

    fn manifest_with(grant: WebauthnGrant) -> CapabilityManifest {
        let mut m = CapabilityManifest::default();
        m.webauthn.push(grant);
        m
    }

    fn base_req() -> AssertRequest {
        AssertRequest {
            relying_party: "example.com".into(),
            challenge: "Y2hhbGxlbmdlLTMy".into(),
            origin: "https://example.com".into(),
            session_id: "sess-1".into(),
            machine_id: "m-1".into(),
            purpose: None,
        }
    }

    #[tokio::test]
    async fn dispatch_denies_when_no_grant_matches_relying_party() {
        let dir = tempfile::tempdir().unwrap();
        let broker = MachineWebauthnBroker::new(
            Arc::new(CapabilityManifest::default()),
            Arc::new(DeviceKeyBroker::new(dir.path())),
            Arc::new(StubUserConsent),
        );
        let err = broker.assert(&base_req(), 42).await.unwrap_err();
        assert!(matches!(err, WebauthnError::RelyingPartyNotAllowed { .. }));
    }

    #[tokio::test]
    async fn dispatch_devicekey_calls_local_broker() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = manifest_with(WebauthnGrant {
            relying_party: "example.com".into(),
            allowed_origins: vec!["https://example.com".into()],
            mode: WebauthnMode::DeviceKey,
            credential_source: CredentialSource::HostKeyFile { path: String::new() },
            requires_approval: false,
        });
        let broker = MachineWebauthnBroker::new(
            Arc::new(manifest),
            Arc::new(DeviceKeyBroker::new(dir.path())),
            Arc::new(StubUserConsent),
        );
        let ok = broker.assert(&base_req(), 42).await.expect("devicekey path");
        assert_eq!(ok.issued_at_ms, 42);
        assert!(!ok.signature.is_empty());
    }

    #[tokio::test]
    async fn dispatch_userconsent_calls_client_and_maps_errors() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = manifest_with(WebauthnGrant {
            relying_party: "example.com".into(),
            allowed_origins: vec!["https://example.com".into()],
            mode: WebauthnMode::UserConsent,
            credential_source: CredentialSource::UserAuthenticator,
            requires_approval: true,
        });
        let broker = MachineWebauthnBroker::new(
            Arc::new(manifest),
            Arc::new(DeviceKeyBroker::new(dir.path())),
            Arc::new(StubUserConsent),
        );
        let err = broker.assert(&base_req(), 0).await.unwrap_err();
        assert_eq!(err, WebauthnError::NoLiveBrowser);
    }
}
