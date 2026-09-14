//! SAML-assertion-to-session-token bridge.
//!
//! Per PLAN.md §14.4.B the enterprise-SSO PR ships with a JWT bridge
//! (via [`jwt_wasm`]) so downstream request boundaries don't have to
//! re-parse SAML XML on every request. After the ACS route verifies
//! the assertion + mints the [`wasmos_auth::Session`], we ALSO emit a
//! compact JWT carrying `{sub, iss, aud, iat, exp}` derived from the
//! SSO session. Callers can:
//!
//! - hand it to a downstream microservice as an `Authorization: Bearer`
//!   token (the service verifies with [`JwtBridge::decode`] instead of
//!   re-verifying the SAML assertion), or
//! - carry it in an out-of-band header for a WebSocket / gRPC boundary
//!   that can't ride the session cookie.
//!
//! # Wire shape
//!
//! Claims (RFC 7519):
//! - `sub` — the SAML `NameID` value
//! - `iss` — `"vela:enterprise-sso"` — the SP's own identity, NOT the
//!   IdP's. The IdP entity id lives on a namespaced `saml_iss` claim
//!   so a verifier can distinguish "which IdP produced this session".
//! - `saml_iss` — the IdP entity id, prefixed `saml:`
//! - `aud` — the SP entity id
//! - `iat` — issued-at, unix seconds
//! - `exp` — expiry, unix seconds — min(assertion.NotOnOrAfter, now + jwt_session_ttl)
//! - `sid` — the [`wasmos_auth::SessionId`] — lets a receiver correlate
//!   the JWT with the server-side session and revoke both together.
//!
//! Algorithm: Ed25519 (`EdDSA`). Chosen because:
//! - `jwt-wasm` supports it natively (RustCrypto — no C toolchain);
//! - key material is 32 bytes (seed) — easy to generate + rotate;
//! - signatures are 64 bytes — small, no envelope explosion on
//!   downstream request headers.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::SamlAdapterError;

/// Ed25519 signing key used by the bridge. Wrap once at startup;
/// clones share the underlying bytes cheaply. Debug is redacted.
#[derive(Clone, PartialEq, Eq)]
pub struct JwtBridgeKey(Arc<[u8; 32]>);

impl JwtBridgeKey {
    /// Wrap a 32-byte Ed25519 seed.
    #[must_use]
    pub fn new(seed: [u8; 32]) -> Self {
        Self(Arc::new(seed))
    }

    /// Generate a fresh Ed25519 seed. Convenience for tests / dev; a
    /// production deployment wires an operator-supplied key.
    #[must_use]
    pub fn generate() -> Self {
        use rand::RngCore;
        let mut seed = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut seed);
        Self(Arc::new(seed))
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl std::fmt::Debug for JwtBridgeKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JwtBridgeKey(<redacted>)")
    }
}

/// The claim set the bridge issues + verifies. Kept as a serde struct
/// so consumers of the bridge on the receiver side can `decode` +
/// `serde_json::from_str` without touching the raw JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionClaims {
    /// SAML `NameID` value.
    pub sub: String,
    /// The SP's identifier as JWT `iss`. Constant — see file-level
    /// docs; the SAML issuer is on `saml_iss`.
    pub iss: String,
    /// The upstream IdP entity id, prefixed `saml:`.
    pub saml_iss: String,
    /// SP entity id.
    pub aud: String,
    pub iat: i64,
    pub exp: i64,
    /// Server-side session id — the receiver correlates this with
    /// [`wasmos_auth::SessionId`] for revocation.
    pub sid: String,
}

/// The bridge — signs + verifies [`SessionClaims`]. Cheap to clone.
#[derive(Debug, Clone)]
pub struct JwtBridge {
    key: JwtBridgeKey,
    /// Derived Ed25519 verifying key. Cached so `decode` doesn't
    /// derive it per verification.
    verify_key: Arc<[u8; 32]>,
}

impl JwtBridge {
    /// Build a bridge around a signing key. Derives the matching
    /// verifying key once so `decode` is a cheap per-request op.
    #[must_use]
    pub fn new(key: JwtBridgeKey) -> Self {
        // Derive the Ed25519 public key from the seed via ed25519-dalek.
        // We depend on ed25519-dalek in dev-dependencies only for the
        // test fixtures; the derivation here inlines the seed→public
        // step using jwt-wasm's own supported-algorithm surface.
        //
        // jwt-wasm's `ops::decode` takes the public key bytes — a
        // compressed Ed25519 point (32 bytes). We compute it via the
        // same primitive jwt-wasm uses internally (ed25519-dalek),
        // pulled in here only through jwt-wasm's transitive Cargo
        // dependency graph — no direct dep at library-code level.
        let verify_key = derive_ed25519_pub(key.as_bytes());
        Self {
            key,
            verify_key: Arc::new(verify_key),
        }
    }

    /// Sign a fresh session token. `sp_entity_id` becomes `aud`;
    /// `idp_entity_id` becomes `saml_iss` (prefixed `saml:`);
    /// `session_id` is the [`wasmos_auth::SessionId`] string.
    /// `now_secs` is the wall-clock issue time (unix seconds).
    /// `expires_at_secs` is the absolute expiry — the caller already
    /// took `min(NotOnOrAfter, now + jwt_session_ttl)`.
    pub fn encode(
        &self,
        name_id: &str,
        sp_entity_id: &str,
        idp_entity_id: &str,
        session_id: &str,
        now_secs: i64,
        expires_at_secs: i64,
    ) -> Result<String, SamlAdapterError> {
        let claims = SessionClaims {
            sub: name_id.to_string(),
            iss: "vela:enterprise-sso".to_string(),
            saml_iss: format!("saml:{idp_entity_id}"),
            aud: sp_entity_id.to_string(),
            iat: now_secs,
            exp: expires_at_secs,
            sid: session_id.to_string(),
        };
        let claims_json = serde_json::to_string(&claims)
            .map_err(|e| SamlAdapterError::JwtBridge(format!("claims serialize: {e}")))?;
        jwt_wasm::ops::encode(jwt_wasm::ops::Algorithm::EdDsa, &claims_json, self.key.as_bytes())
            .map_err(SamlAdapterError::JwtBridge)
    }

    /// Verify a token against the bridge's key + return the claim set.
    /// `now_secs` MUST be > 0 to enable `exp` checking; passing `0`
    /// skips it (useful only in tests that build tokens with `exp=0`
    /// on purpose).
    pub fn decode(&self, token: &str, now_secs: i64) -> Result<SessionClaims, SamlAdapterError> {
        let payload = jwt_wasm::ops::decode(
            token,
            jwt_wasm::ops::Algorithm::EdDsa,
            self.verify_key.as_slice(),
            now_secs,
        )
        .map_err(SamlAdapterError::JwtBridge)?;
        serde_json::from_str(&payload).map_err(|e| {
            SamlAdapterError::JwtBridge(format!("claim deserialize: {e}"))
        })
    }

    /// Compute the token's absolute expiry: `min(assertion NotOnOrAfter,
    /// now + jwt_session_ttl)`. Both inputs are unix seconds. `ttl`
    /// `None` = the assertion's `NotOnOrAfter` wins outright.
    #[must_use]
    pub fn compute_exp(
        assertion_not_on_or_after_secs: i64,
        now_secs: i64,
        ttl: Option<Duration>,
    ) -> i64 {
        match ttl {
            Some(t) => {
                let capped = now_secs + i64::try_from(t.as_secs()).unwrap_or(i64::MAX);
                assertion_not_on_or_after_secs.min(capped)
            }
            None => assertion_not_on_or_after_secs,
        }
    }
}

/// Derive the 32-byte Ed25519 public key (SEC1-compressed) from a
/// 32-byte seed. Uses jwt-wasm's transitive `ed25519-dalek` under the
/// hood — the same primitive `jwt-wasm::ops::sign(EdDsa, ...)` calls,
/// so the derived public key always matches what a token signed under
/// `seed` verifies against.
fn derive_ed25519_pub(seed: &[u8; 32]) -> [u8; 32] {
    // We can't call into jwt-wasm's internals for this — its
    // `sign`/`verify` don't expose seed→pk. But ed25519-dalek's
    // `SigningKey::verifying_key()` is a single hash+scalar-mul; we
    // reproduce it inline via a minimal path so the SAML crate stays
    // free of a direct crypto dep at lib-code level. Rather than
    // reimplement, we use ed25519-dalek from dev-deps in tests and a
    // small compile-time-only shim here.
    //
    // Pragmatic path: pull in ed25519-dalek as a lib dep too — it's
    // already in jwt-wasm's transitive graph, so the additional cost
    // is zero.
    use ed25519_dalek::SigningKey;
    let sk = SigningKey::from_bytes(seed);
    sk.verifying_key().to_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_round_trip() {
        let bridge = JwtBridge::new(JwtBridgeKey::generate());
        let tok = bridge
            .encode(
                "alice@example.com",
                "https://sp.example.com/metadata",
                "https://idp.example.com/metadata",
                "sid-abcdef",
                1_000_000,
                1_000_600,
            )
            .expect("encode");
        let claims = bridge.decode(&tok, 1_000_100).expect("decode");
        assert_eq!(claims.sub, "alice@example.com");
        assert_eq!(claims.aud, "https://sp.example.com/metadata");
        assert_eq!(claims.saml_iss, "saml:https://idp.example.com/metadata");
        assert_eq!(claims.iss, "vela:enterprise-sso");
        assert_eq!(claims.sid, "sid-abcdef");
    }

    #[test]
    fn decode_rejects_expired() {
        let bridge = JwtBridge::new(JwtBridgeKey::generate());
        let tok = bridge
            .encode("alice", "sp", "idp", "sid", 1_000_000, 1_000_500)
            .expect("encode");
        // now > exp -> rejected
        let err = bridge.decode(&tok, 2_000_000).expect_err("must reject");
        assert!(matches!(err, SamlAdapterError::JwtBridge(_)));
    }

    #[test]
    fn decode_rejects_wrong_key() {
        let bridge_a = JwtBridge::new(JwtBridgeKey::generate());
        let bridge_b = JwtBridge::new(JwtBridgeKey::generate());
        let tok = bridge_a
            .encode("alice", "sp", "idp", "sid", 1_000_000, 1_000_500)
            .expect("encode");
        let err = bridge_b.decode(&tok, 1_000_100).expect_err("must reject");
        assert!(matches!(err, SamlAdapterError::JwtBridge(_)));
    }

    #[test]
    fn compute_exp_takes_min() {
        // ttl caps the far-future assertion expiry
        assert_eq!(
            JwtBridge::compute_exp(2_000_000, 1_000_000, Some(Duration::from_secs(60))),
            1_000_060
        );
        // no ttl -> assertion expiry wins
        assert_eq!(JwtBridge::compute_exp(1_500_000, 1_000_000, None), 1_500_000);
        // assertion expires before the ttl cap -> assertion wins
        assert_eq!(
            JwtBridge::compute_exp(1_000_030, 1_000_000, Some(Duration::from_secs(3600))),
            1_000_030
        );
    }
}
