//! Principal, session, and WebAuthn assertion types.
//!
//! The Principal identifies who is calling controld — populated from a valid
//! WebAuthn-minted session. Attached to admission requests so execd can audit
//! who admitted a machine, and threaded into the WebAuthn broker's UserConsent
//! mode to know whose browser to push a challenge to.

/// A caller identity. Opaque outside of controld — inside, it maps to a
/// credential set + audit trail.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct PrincipalId(pub String);

impl PrincipalId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Session identifier — the bearer token minted by /v1/auth/assert/finish.
/// Opaque to callers; controld maps it to a Principal and expiry.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct SessionId(pub String);

impl SessionId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A validated caller — populated by the axum Principal extractor from a bearer
/// token. Passed into admission handlers and threaded into ExecutionRequest.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Principal {
    pub id: PrincipalId,
    pub session_id: SessionId,
    /// Milliseconds since epoch; extractor rejects sessions past this.
    pub expires_at_ms: u64,
    /// Base64url-encoded credential id (WebAuthn `credentialId`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
}

impl Principal {
    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.expires_at_ms
    }
}

/// A single WebAuthn assertion returned by the broker.
///
/// All fields are base64url-encoded bytes so the shape crosses the WIT boundary
/// as strings. The broker guarantees the assertion is bound to (relying_party,
/// challenge); consumers verify the signature against the credential's public key.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WebauthnAssertion {
    pub credential_id: String,
    pub signature: String,
    pub client_data_json: String,
    pub authenticator_data: String,
    /// Milliseconds since epoch when the assertion was produced (for replay windows).
    pub issued_at_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn principal_expiry_boundary() {
        let p = Principal {
            id: PrincipalId::new("user-1"),
            session_id: SessionId::new("sess-abc"),
            expires_at_ms: 1000,
            credential_id: None,
        };
        assert!(!p.is_expired(999));
        assert!(p.is_expired(1000));
        assert!(p.is_expired(1001));
    }

    #[test]
    fn assertion_roundtrips_json() {
        let a = WebauthnAssertion {
            credential_id: "cred-b64".into(),
            signature: "sig-b64".into(),
            client_data_json: "cdj-b64".into(),
            authenticator_data: "ad-b64".into(),
            issued_at_ms: 42,
        };
        let s = serde_json::to_string(&a).unwrap();
        let parsed: WebauthnAssertion = serde_json::from_str(&s).unwrap();
        assert_eq!(parsed.credential_id, "cred-b64");
        assert_eq!(parsed.issued_at_ms, 42);
    }
}
