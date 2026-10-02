//! Platform-secure [`CredentialStore`] adapter.
//!
//! Thin wrapper over the cross-platform `keyring` crate. Delegates
//! persistence to the OS secret facility of the running platform:
//!
//! | OS       | Backend                        |
//! |----------|--------------------------------|
//! | macOS    | Keychain                       |
//! | Linux    | Secret Service (via DBus)      |
//! | Windows  | Credential Manager             |
//!
//! Campaign IX Slice 1 §D4 (sealed): *"No long-lived OAuth
//! credential is persisted in plaintext by the normal login
//! path."* This crate is the normal-login-path implementation
//! satisfying that criterion.
//!
//! ## Scope
//!
//! This crate contains ZERO OAuth, refresh, login-flow, or
//! Cobalt-specific behavior. It serialises [`PersistedCredential`]
//! into the backing store and reads it back. That is the whole
//! surface. All identity / token-lifecycle logic lives in
//! `wasmos-cli-login` + `wasmos-tokens`.
//!
//! ## Fail-explicit policy (sealed D4)
//!
//! If the OS secret facility is unavailable (no Keychain daemon,
//! Secret Service DBus not reachable, locked-down Windows image,
//! headless Linux without a running keyring agent), [`put`] /
//! [`get`] / [`delete`] fail with [`StoreError::Backend`]. There
//! is NO silent fallback to a plaintext file on disk — doing so
//! would defeat the sealed closure criterion.
//!
//! Callers that genuinely need to run without a keyring (CI
//! runners, scripted tests) should use `wasmos_tokens::MemoryStore`
//! explicitly, which is honestly ephemeral and cannot be mistaken
//! for durable persistence.
//!
//! [`put`]: KeyringStore::put
//! [`get`]: KeyringStore::get
//! [`delete`]: KeyringStore::delete

#![deny(missing_docs)]
#![warn(unreachable_pub)]

use async_trait::async_trait;
use keyring::{Entry, Error as KeyringCrateError};
use thiserror::Error;
use wasmos_tokens::{CredentialStore, PersistedCredential, StoreError, StoreKey};

/// `CredentialStore` backed by the OS secret facility.
///
/// Construct with [`KeyringStore::for_service`]. The `service`
/// string is the identifier the backing store namespaces entries
/// by (e.g. `"cobalt-cli"`). The [`StoreKey`] handed to each call
/// becomes the backing store's `user` / account component.
///
/// `KeyringStore` is `Send + Sync + Clone` so it slots directly
/// into `Arc<dyn CredentialStore>` without additional wrapping.
#[derive(Debug, Clone)]
pub struct KeyringStore {
    service: String,
}

impl KeyringStore {
    /// Construct a store bound to the given `service` name.
    ///
    /// The `service` string is NON-SECRET metadata the backing
    /// store uses to namespace entries. The access-token and
    /// refresh-token live only inside the secret payload — see
    /// the module docs' fail-explicit policy and payload layout.
    pub fn for_service(service: impl Into<String>) -> Result<Self, KeyringError> {
        let service = service.into();
        if service.is_empty() {
            return Err(KeyringError::EmptyService);
        }
        Ok(Self { service })
    }

    /// The service string this store namespaces entries under.
    /// Exposed read-only for diagnostics.
    pub fn service(&self) -> &str {
        &self.service
    }

    /// Build a keyring entry for the given key. Returns a
    /// [`KeyringError::Backend`] if the backing store refuses to
    /// construct one (platform not available, unsupported key
    /// characters, etc.).
    fn entry(&self, key: &StoreKey) -> Result<Entry, StoreError> {
        Entry::new(&self.service, key.as_str()).map_err(crate_err_to_store)
    }
}

#[async_trait]
impl CredentialStore for KeyringStore {
    async fn put(
        &self,
        key: &StoreKey,
        cred: &PersistedCredential,
    ) -> Result<(), StoreError> {
        // Serialise the whole credential into the backing store
        // as the secret payload. The access_token and
        // refresh_token's SecretString serde impls deliberately
        // exit the redaction boundary (documented in
        // wasmos-tokens::SecretString); the backing store is the
        // trustworthy destination that boundary is scoped for.
        let payload = serde_json::to_string(cred)
            .map_err(|e| StoreError::Serde(e.to_string()))?;
        let entry = self.entry(key)?;
        entry
            .set_password(&payload)
            .map_err(crate_err_to_store)?;
        Ok(())
    }

    async fn get(
        &self,
        key: &StoreKey,
    ) -> Result<Option<PersistedCredential>, StoreError> {
        let entry = self.entry(key)?;
        match entry.get_password() {
            Ok(payload) => {
                let cred: PersistedCredential = serde_json::from_str(&payload)
                    .map_err(|e| StoreError::Serde(e.to_string()))?;
                Ok(Some(cred))
            }
            // Missing key is NOT a backend failure — the trait
            // contract requires `Ok(None)`.
            Err(KeyringCrateError::NoEntry) => Ok(None),
            Err(e) => Err(crate_err_to_store(e)),
        }
    }

    async fn delete(&self, key: &StoreKey) -> Result<(), StoreError> {
        let entry = self.entry(key)?;
        match entry.delete_credential() {
            Ok(()) => Ok(()),
            // Idempotent delete — missing is Ok.
            Err(KeyringCrateError::NoEntry) => Ok(()),
            Err(e) => Err(crate_err_to_store(e)),
        }
    }
}

/// Errors surfaced by [`KeyringStore::for_service`] construction.
///
/// Runtime failures land in [`StoreError`] via the trait, not
/// here — this type exists only for the one place a caller
/// explicitly builds a store.
#[derive(Debug, Error)]
pub enum KeyringError {
    /// Empty `service` strings don't namespace anything and are
    /// almost always a bug — rejected at construction.
    #[error("service name must not be empty")]
    EmptyService,

    /// Backing-store refused the construction (e.g. missing
    /// daemon on Linux).
    #[error("backend: {0}")]
    Backend(String),
}

fn crate_err_to_store(e: KeyringCrateError) -> StoreError {
    StoreError::Backend(e.to_string())
}

#[cfg(test)]
mod tests {
    //! The MOST valuable tests for this crate are integration
    //! tests that touch a real OS keychain — those live in
    //! `wasmos-cli-login`'s acceptance-test crate (Campaign IX
    //! Slice 1 commit 4). Here we exercise only what we can
    //! without side effects on the host's secret store:
    //! construction, service validation, and the StoreError
    //! surfacing contract.

    use super::*;

    #[test]
    fn for_service_rejects_empty_service() {
        let err = KeyringStore::for_service("").unwrap_err();
        assert!(matches!(err, KeyringError::EmptyService), "{err:?}");
    }

    #[test]
    fn for_service_accepts_nonempty_service() {
        let s = KeyringStore::for_service("test-service").unwrap();
        assert_eq!(s.service(), "test-service");
    }

    #[test]
    fn crate_err_to_store_surfaces_message() {
        // Pick a variant with a stable Display shape.
        let got = crate_err_to_store(KeyringCrateError::NoEntry);
        match got {
            StoreError::Backend(_) => {} // expected variant
            other => panic!("expected Backend variant, got {other:?}"),
        }
    }
}
