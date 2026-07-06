//! UserConsent client — asks a control plane to run the WebAuthn ceremony
//! against the admitting user's live browser session.
//!
//! Concrete implementations live outside this crate:
//!
//! - In controld itself, `ConsentRegistry::request_user_consent` is an
//!   *in-process* impl (called directly).
//! - On execd, an HTTP client will POST to controld's `/v1/consent/request`
//!   with the admitted session's bearer token, and controld hands the request
//!   to its `ConsentRegistry`. That HTTP client is the follow-up work; today
//!   this module ships a `DenyingUserConsentClient` that always returns
//!   `NoLiveBrowser`, so `MachineWebauthnBroker` type-checks and the
//!   DeviceKey path is fully wired.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::broker::{AssertRequest, DelegatedAssertion, WebauthnError};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UserConsentError {
    NoLiveBrowser,
    UserDeclined,
    Timeout,
    SessionRevoked { session_id: String },
    Transport { detail: String },
}

impl std::fmt::Display for UserConsentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoLiveBrowser => write!(f, "no live browser attached"),
            Self::UserDeclined => write!(f, "user declined"),
            Self::Timeout => write!(f, "consent timed out"),
            Self::SessionRevoked { session_id } =>
                write!(f, "session revoked: {}", session_id),
            Self::Transport { detail } => write!(f, "transport error: {}", detail),
        }
    }
}

impl std::error::Error for UserConsentError {}

impl From<UserConsentError> for WebauthnError {
    fn from(e: UserConsentError) -> Self {
        match e {
            UserConsentError::NoLiveBrowser => WebauthnError::NoLiveBrowser,
            UserConsentError::UserDeclined => WebauthnError::UserDeclined,
            UserConsentError::Timeout => WebauthnError::Timeout,
            UserConsentError::SessionRevoked { session_id } =>
                WebauthnError::SessionRevoked { session_id },
            UserConsentError::Transport { detail } =>
                WebauthnError::BrokerError { detail },
        }
    }
}

/// Transport that carries an `AssertRequest` to whatever runs the consent
/// ceremony (browser via controld WS; something else in tests).
///
/// `allowed_origins` is passed in explicitly rather than looked up on the
/// request because AssertRequest does not carry it — the origin whitelist
/// is a manifest-side artifact resolved by `MachineWebauthnBroker` at
/// dispatch time, and the client must forward it so controld can enforce
/// the whitelist browser-side.
#[async_trait]
pub trait UserConsentClient: Send + Sync {
    async fn request(
        &self,
        req: &AssertRequest,
        allowed_origins: &[String],
    ) -> Result<DelegatedAssertion, UserConsentError>;
}

/// Zero-config placeholder for hosts that haven't wired up a real client yet.
/// Every `request` returns `NoLiveBrowser` — the machine sees the same shape
/// it would see if controld had no live tab attached, so guest fallback logic
/// works uniformly.
pub struct DenyingUserConsentClient;

#[async_trait]
impl UserConsentClient for DenyingUserConsentClient {
    async fn request(
        &self,
        _req: &AssertRequest,
        _allowed_origins: &[String],
    ) -> Result<DelegatedAssertion, UserConsentError> {
        Err(UserConsentError::NoLiveBrowser)
    }
}
