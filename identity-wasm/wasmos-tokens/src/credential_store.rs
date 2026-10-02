//! Durable credential-store substrate.
//!
//! This module generalises what the in-memory [`TokenCache`] does
//! into a pluggable storage trait so that long-lived OAuth
//! credentials (access tokens, refresh tokens, id-token claims)
//! can survive process termination.
//!
//! The trait is OAuth / OIDC-generic — it does NOT carry CLI
//! login-flow state (no PKCE verifier, no `state`, no redirect
//! port). Those belong to the in-flight dance and never persist.
//! See `wasmos-cli-login` design doc §D3.
//!
//! ## Platform adapters
//!
//! `MemoryStore` in this crate is the test / ephemeral default.
//! Durable implementations live in follow-on crates — the normal
//! CLI path uses `wasmos-credentials-keyring` on top of the OS
//! secret facility (macOS Keychain, Linux Secret Service, Windows
//! Credential Manager). See Campaign-IX Slice 1 §D4: no long-lived
//! OAuth credential may be persisted in plaintext by the normal
//! login path.
//!
//! ## Relationship to [`TokenCache`]
//!
//! [`TokenCache`] is in-memory only and keyed by
//! [`TokenCacheKey`]'s precise `client_credentials` shape. The
//! `CredentialStore` trait is more general — any backend decides
//! how to persist a [`PersistedCredential`] under an opaque
//! [`StoreKey`]. The two coexist; adopting one does not require
//! migrating from the other.
//!
//! [`TokenCache`]: crate::TokenCache
//! [`TokenCacheKey`]: crate::TokenCacheKey

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::RwLock;

use crate::{SecretString, TokenType};

/// Opaque identifier under which a credential is persisted.
///
/// Chosen by the caller (typically the login flow — the usual
/// pattern is a stable hash of `issuer` + `client_id` + sorted
/// `scopes`). The store treats it as opaque; two different login
/// configs that happen to hash the same WILL collide, and that
/// is the caller's responsibility to prevent.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StoreKey(pub String);

impl StoreKey {
    /// Construct from any `impl Into<String>`.
    pub fn new(key: impl Into<String>) -> Self {
        StoreKey(key.into())
    }

    /// Borrow the inner string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for StoreKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Persisted OAuth / OIDC credential record.
///
/// Deliberately OAuth-generic — see `wasmos-cli-login` design
/// §D3. Fields capture only what the token *lifecycle* needs
/// (acquire, present, refresh, invalidate). PKCE verifiers,
/// authorization `state` tokens, loopback redirect ports and
/// other login-flow state are NEVER persisted here.
///
/// ## Serialization & secrecy
///
/// `serde::Serialize` is implemented so platform adapters can
/// round-trip through JSON / CBOR into secure backing stores
/// (Keychain, Secret Service, Credential Manager). The two
/// secret-bearing fields — `access_token` and `refresh_token`
/// — use [`SecretString`], whose serde impl **deliberately exits
/// the redaction boundary** (see [`SecretString`] docs). Only
/// call `serde_json::to_vec` on a `PersistedCredential` when
/// writing to a backing store the deployment considers
/// trustworthy for secret-at-rest. Plaintext on disk by the
/// normal login path is a sealed closure-criterion violation
/// (see Campaign IX Slice 1 §D4).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedCredential {
    /// Issuer URL at the time of acquisition.
    pub issuer: String,

    /// Client identifier used to acquire the token (public
    /// client — RFC 8252).
    pub client_id: String,

    /// Scopes the AS actually granted (not necessarily the
    /// scopes requested — the server may narrow).
    pub scopes: Vec<String>,

    /// Access token value.
    pub access_token: SecretString,

    /// Token-type URN (RFC 8693 §3). Serialised through the
    /// canonical URN string so adapters do not depend on this
    /// crate's internal enum shape.
    #[serde(with = "token_type_serde")]
    pub token_type: TokenType,

    /// Expiry as Unix seconds since 1970-01-01 UTC.
    pub expires_at: u64,

    /// Refresh token if the AS issued one.
    pub refresh_token: Option<SecretString>,

    /// `id_token` claims parsed to a plain `Value`. Kept opaque
    /// so this crate does not dictate claim shape (the AS /
    /// relying party decide).
    pub id_token_claims: serde_json::Value,
}

/// Errors a backing store may surface. Kept narrow — the trait
/// does not promise a particular backend's error taxonomy; most
/// adapter failures land in [`StoreError::Backend`].
#[derive(Debug, Error)]
pub enum StoreError {
    /// Filesystem / network / backend I/O failure.
    #[error("io: {0}")]
    Io(String),

    /// Serialisation / deserialisation failed.
    #[error("serde: {0}")]
    Serde(String),

    /// Backend-specific failure (keychain error, Secret Service
    /// unavailable, etc.). Message is forwarded verbatim.
    #[error("backend: {0}")]
    Backend(String),
}

/// Pluggable persistence for [`PersistedCredential`] records.
///
/// Adapters implementing this trait sit under `wasmos-cli-login`
/// (which never knows about Keychain / libsecret / Credential
/// Manager directly — see Slice 1 design §D1).
///
/// ## Required semantics
///
/// - `put` is upsert — if `key` already exists, it is replaced.
/// - `get(key)` returns `Ok(None)` for missing keys; a backend
///   error must be `Err(StoreError::...)`, never a silent
///   `Ok(None)`.
/// - `delete(key)` is idempotent — deleting a missing key is
///   `Ok(())`, not an error.
/// - Implementations MUST be safe for concurrent calls across
///   async tasks (the trait is `Send + Sync`).
#[async_trait]
pub trait CredentialStore: Send + Sync {
    /// Persist a credential under `key`, overwriting any prior
    /// value for that key.
    async fn put(
        &self,
        key: &StoreKey,
        cred: &PersistedCredential,
    ) -> Result<(), StoreError>;

    /// Fetch the credential at `key`. Missing-key returns
    /// `Ok(None)`.
    async fn get(
        &self,
        key: &StoreKey,
    ) -> Result<Option<PersistedCredential>, StoreError>;

    /// Delete the credential at `key`. Idempotent.
    async fn delete(&self, key: &StoreKey) -> Result<(), StoreError>;
}

/// In-memory [`CredentialStore`] — the test / ephemeral default.
///
/// Behaves correctly for the trait contract but obviously does
/// not survive process termination. Durable persistence is a
/// platform-adapter crate's job. See `wasmos-credentials-keyring`.
#[derive(Default, Clone)]
pub struct MemoryStore {
    inner: Arc<RwLock<HashMap<StoreKey, PersistedCredential>>>,
}

impl MemoryStore {
    /// Fresh empty store.
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl CredentialStore for MemoryStore {
    async fn put(
        &self,
        key: &StoreKey,
        cred: &PersistedCredential,
    ) -> Result<(), StoreError> {
        let mut g = self.inner.write().await;
        g.insert(key.clone(), cred.clone());
        Ok(())
    }

    async fn get(
        &self,
        key: &StoreKey,
    ) -> Result<Option<PersistedCredential>, StoreError> {
        let g = self.inner.read().await;
        Ok(g.get(key).cloned())
    }

    async fn delete(&self, key: &StoreKey) -> Result<(), StoreError> {
        let mut g = self.inner.write().await;
        g.remove(key);
        Ok(())
    }
}

// -------------------------------------------------------------
// `token_type` serde shim — persist the canonical URN string so
// adapters do not depend on this crate's enum shape.
// -------------------------------------------------------------
mod token_type_serde {
    use super::TokenType;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(v: &TokenType, s: S) -> Result<S::Ok, S::Error> {
        v.as_urn().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<TokenType, D::Error> {
        let urn = String::deserialize(d)?;
        Ok(match urn.as_str() {
            "urn:ietf:params:oauth:token-type:access_token" => TokenType::AccessToken,
            "urn:ietf:params:oauth:token-type:id_token" => TokenType::IdToken,
            "urn:ietf:params:oauth:token-type:jwt" => TokenType::Jwt,
            "urn:ietf:params:oauth:token-type:saml1" => TokenType::Saml1,
            "urn:ietf:params:oauth:token-type:saml2" => TokenType::Saml2,
            _ => TokenType::Other(urn),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PersistedCredential {
        PersistedCredential {
            issuer: "https://idp.example".into(),
            client_id: "cobalt-cli".into(),
            scopes: vec!["openid".into(), "profile".into()],
            access_token: SecretString::new("acc-123"),
            token_type: TokenType::AccessToken,
            expires_at: 1_780_000_000,
            refresh_token: Some(SecretString::new("ref-abc")),
            id_token_claims: serde_json::json!({ "sub": "alice", "aud": "cobalt" }),
        }
    }

    #[tokio::test]
    async fn memory_store_round_trip() {
        let store = MemoryStore::new();
        let key = StoreKey::new("k1");
        assert!(store.get(&key).await.unwrap().is_none());
        store.put(&key, &sample()).await.unwrap();
        let got = store.get(&key).await.unwrap().unwrap();
        assert_eq!(got.issuer, "https://idp.example");
        assert_eq!(got.scopes, vec!["openid", "profile"]);
        assert_eq!(got.access_token.as_str(), "acc-123");
        assert_eq!(
            got.refresh_token.as_ref().map(|s| s.as_str()),
            Some("ref-abc")
        );
        assert_eq!(got.id_token_claims["sub"], "alice");
    }

    #[tokio::test]
    async fn memory_store_put_overwrites() {
        let store = MemoryStore::new();
        let key = StoreKey::new("k2");
        store.put(&key, &sample()).await.unwrap();
        let mut c2 = sample();
        c2.access_token = SecretString::new("acc-REPLACED");
        store.put(&key, &c2).await.unwrap();
        let got = store.get(&key).await.unwrap().unwrap();
        assert_eq!(got.access_token.as_str(), "acc-REPLACED");
    }

    #[tokio::test]
    async fn memory_store_delete_idempotent() {
        let store = MemoryStore::new();
        let key = StoreKey::new("k3");
        // delete missing → Ok
        store.delete(&key).await.unwrap();
        store.put(&key, &sample()).await.unwrap();
        store.delete(&key).await.unwrap();
        assert!(store.get(&key).await.unwrap().is_none());
        // delete missing again → still Ok
        store.delete(&key).await.unwrap();
    }

    #[test]
    fn persisted_credential_json_round_trip() {
        let before = sample();
        let bytes = serde_json::to_vec(&before).expect("serialise");
        let after: PersistedCredential =
            serde_json::from_slice(&bytes).expect("deserialise");
        assert_eq!(after.issuer, before.issuer);
        assert_eq!(after.client_id, before.client_id);
        assert_eq!(after.scopes, before.scopes);
        assert_eq!(after.access_token.as_str(), before.access_token.as_str());
        assert_eq!(after.token_type, before.token_type);
        assert_eq!(after.expires_at, before.expires_at);
        assert_eq!(
            after.refresh_token.as_ref().map(|s| s.as_str()),
            before.refresh_token.as_ref().map(|s| s.as_str()),
        );
        assert_eq!(after.id_token_claims, before.id_token_claims);
    }

    #[test]
    fn token_type_other_round_trips_via_urn() {
        let before = PersistedCredential {
            token_type: TokenType::Other("urn:example:custom".into()),
            ..sample()
        };
        let bytes = serde_json::to_vec(&before).unwrap();
        let after: PersistedCredential = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(after.token_type, TokenType::Other("urn:example:custom".into()));
    }

    #[test]
    fn store_key_display_and_eq() {
        let a = StoreKey::new("abc");
        let b = StoreKey("abc".to_string());
        assert_eq!(a, b);
        assert_eq!(format!("{a}"), "abc");
        assert_eq!(a.as_str(), "abc");
    }
}
