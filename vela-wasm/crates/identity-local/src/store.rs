//! [`LocalIdentityStore`] trait + [`InMemoryStore`] reference impl.
//!
//! The trait is pluggable so a project can swap in SQLite (or any other
//! backend) later without touching the mounted routes. The in-memory
//! backend is what `vela init`'s local dev flow uses out of the box.
//!
//! # Password hashing
//!
//! Argon2id via the [`argon2`] crate at defaults (`Argon2::default()`).
//! The trait methods take plaintext at the call boundary and hash
//! internally; callers never see or store the plaintext.

use std::collections::HashMap;
use std::sync::Arc;

use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use async_trait::async_trait;
use rand_core::OsRng;
use tokio::sync::RwLock;

use wasmos_auth::types::{PrincipalKind, PrincipalRecord};

/// The provider-scoped `issuer` string every principal minted by this
/// crate carries. Callers can filter on this via
/// [`PrincipalRecord::global_id`] to recognise local-provider identities.
pub const LOCAL_ISSUER: &str = "vela:local";

/// Errors the store can surface. Kept separate from
/// [`wasmos_auth::AuthError`] because the store doesn't know whether
/// its caller wants a `not-authenticated` vs. `invalid-credentials`
/// mapping — the route handler chooses.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum IdentityError {
    /// The user does not exist. Distinct from `WrongPassword` so admin
    /// tooling can distinguish "typo'd their name" from "wrong
    /// password".
    #[error("unknown user: {0}")]
    UnknownUser(String),
    /// The user exists but the presented password did not verify.
    #[error("wrong password")]
    WrongPassword,
    /// The user already exists (create-only path).
    #[error("user already exists: {0}")]
    AlreadyExists(String),
    /// argon2 hashing failure — should not normally happen. Wraps the
    /// underlying error message.
    #[error("hash error: {0}")]
    Hash(String),
    /// Argon2 verification returned an error other than "mismatch"
    /// (malformed stored hash, unsupported params). Distinct from
    /// `WrongPassword`.
    #[error("verify error: {0}")]
    Verify(String),
}

/// The pluggable store interface. Every method is `async` so a SQLite /
/// Postgres backend can drive I/O; the in-memory reference impl
/// trivially satisfies the async signature.
///
/// # Invariants
///
/// - `create_user` returns [`IdentityError::AlreadyExists`] on
///   duplicate names — no silent overwrite.
/// - `verify` MUST NOT reveal via timing or error variant whether the
///   user exists (the route handler collapses `UnknownUser` +
///   `WrongPassword` into a single 401 response, but the store still
///   distinguishes them for admin / audit paths).
/// - `list` returns the principals as `PrincipalRecord`s — passwords
///   are never exposed through this trait.
#[async_trait]
pub trait LocalIdentityStore: Send + Sync {
    /// Register a new user. Returns the freshly-minted principal.
    async fn create_user(
        &self,
        name: &str,
        password: &str,
    ) -> Result<PrincipalRecord, IdentityError>;

    /// Look up `name` and verify `password`. Returns the principal
    /// record on success.
    async fn verify(
        &self,
        name: &str,
        password: &str,
    ) -> Result<PrincipalRecord, IdentityError>;

    /// Look up `name`. Returns `None` if the user does not exist.
    /// Callers use this to short-circuit `dev_login(name)` without a
    /// password.
    async fn get(&self, name: &str) -> Option<PrincipalRecord>;

    /// Enumerate every registered principal. Used by admin tooling and
    /// by `vela dev`'s list-users command. Order is unspecified.
    async fn list(&self) -> Vec<PrincipalRecord>;
}

/// The in-memory reference implementation. Backed by a `HashMap` under
/// a `RwLock`; suitable for tests, `vela dev`, and small dev apps.
/// Production wires its own backend (SQLite, Postgres, …) via a fresh
/// [`LocalIdentityStore`] impl.
#[derive(Debug, Default)]
pub struct InMemoryStore {
    inner: RwLock<HashMap<String, StoredUser>>,
}

#[derive(Debug, Clone)]
struct StoredUser {
    principal: PrincipalRecord,
    /// argon2 PHC string. Never exposed through the trait surface.
    hash: String,
}

#[async_trait]
impl LocalIdentityStore for InMemoryStore {
    async fn create_user(
        &self,
        name: &str,
        password: &str,
    ) -> Result<PrincipalRecord, IdentityError> {
        {
            let read = self.inner.read().await;
            if read.contains_key(name) {
                return Err(IdentityError::AlreadyExists(name.to_owned()));
            }
        }
        let hash = hash_password(password)?;
        let principal = PrincipalRecord::new(
            Arc::<str>::from(name),
            PrincipalKind::HumanUser,
            Arc::<str>::from(LOCAL_ISSUER),
        );
        let mut write = self.inner.write().await;
        // Double-check under the write lock — another task may have
        // raced in between the read and the write.
        if write.contains_key(name) {
            return Err(IdentityError::AlreadyExists(name.to_owned()));
        }
        write.insert(
            name.to_owned(),
            StoredUser {
                principal: principal.clone(),
                hash,
            },
        );
        Ok(principal)
    }

    async fn verify(
        &self,
        name: &str,
        password: &str,
    ) -> Result<PrincipalRecord, IdentityError> {
        let read = self.inner.read().await;
        let user = read
            .get(name)
            .ok_or_else(|| IdentityError::UnknownUser(name.to_owned()))?;
        verify_password(&user.hash, password)?;
        Ok(user.principal.clone())
    }

    async fn get(&self, name: &str) -> Option<PrincipalRecord> {
        self.inner.read().await.get(name).map(|u| u.principal.clone())
    }

    async fn list(&self) -> Vec<PrincipalRecord> {
        self.inner
            .read()
            .await
            .values()
            .map(|u| u.principal.clone())
            .collect()
    }
}

/// Hash `password` with `Argon2::default()`, returning a PHC-formatted
/// string suitable for persistence. Public in the crate so tests can
/// drive it directly.
pub(crate) fn hash_password(password: &str) -> Result<String, IdentityError> {
    let salt = SaltString::generate(&mut OsRng);
    let argon = Argon2::default();
    let hash = argon
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| IdentityError::Hash(e.to_string()))?
        .to_string();
    Ok(hash)
}

/// Verify `password` against `stored_hash`. Returns `Ok(())` on match,
/// `Err(IdentityError::WrongPassword)` on mismatch, or
/// `Err(IdentityError::Verify)` on a malformed stored hash.
pub(crate) fn verify_password(
    stored_hash: &str,
    password: &str,
) -> Result<(), IdentityError> {
    let parsed = PasswordHash::new(stored_hash)
        .map_err(|e| IdentityError::Verify(e.to_string()))?;
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .map_err(|e| match e {
            argon2::password_hash::Error::Password => IdentityError::WrongPassword,
            other => IdentityError::Verify(other.to_string()),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn create_then_verify_round_trip() {
        let store = InMemoryStore::default();
        let p = store
            .create_user("alice", "correct-horse-battery-staple")
            .await
            .expect("create");
        assert_eq!(p.id.as_ref(), "alice");
        assert_eq!(p.issuer.as_ref(), LOCAL_ISSUER);
        assert_eq!(p.kind, PrincipalKind::HumanUser);

        let back = store
            .verify("alice", "correct-horse-battery-staple")
            .await
            .expect("verify");
        assert_eq!(back, p);
    }

    #[tokio::test]
    async fn wrong_password_returns_wrong_password() {
        let store = InMemoryStore::default();
        store.create_user("alice", "sekret").await.unwrap();
        let err = store.verify("alice", "wrong").await.unwrap_err();
        assert_eq!(err, IdentityError::WrongPassword);
    }

    #[tokio::test]
    async fn unknown_user_returns_unknown_user() {
        let store = InMemoryStore::default();
        let err = store.verify("nobody", "sekret").await.unwrap_err();
        assert_eq!(err, IdentityError::UnknownUser("nobody".into()));
    }

    #[tokio::test]
    async fn duplicate_create_returns_already_exists() {
        let store = InMemoryStore::default();
        store.create_user("alice", "sekret").await.unwrap();
        let err = store.create_user("alice", "sekret2").await.unwrap_err();
        assert_eq!(err, IdentityError::AlreadyExists("alice".into()));
    }

    #[tokio::test]
    async fn get_returns_the_principal_or_none() {
        let store = InMemoryStore::default();
        assert!(store.get("alice").await.is_none());
        store.create_user("alice", "sekret").await.unwrap();
        let p = store.get("alice").await.unwrap();
        assert_eq!(p.id.as_ref(), "alice");
    }

    #[tokio::test]
    async fn list_returns_every_registered_user() {
        let store = InMemoryStore::default();
        store.create_user("alice", "a").await.unwrap();
        store.create_user("bob", "b").await.unwrap();
        store.create_user("carol", "c").await.unwrap();
        let mut names: Vec<String> =
            store.list().await.into_iter().map(|p| p.id.to_string()).collect();
        names.sort();
        assert_eq!(names, vec!["alice", "bob", "carol"]);
    }

    #[test]
    fn hash_password_does_not_return_plaintext() {
        let hash = hash_password("hunter2").unwrap();
        assert!(!hash.contains("hunter2"));
        // PHC prefix for argon2id / argon2i / argon2d.
        assert!(hash.starts_with("$argon2"));
    }

    #[test]
    fn verify_password_direct_round_trip() {
        let hash = hash_password("hunter2").unwrap();
        assert!(verify_password(&hash, "hunter2").is_ok());
        assert_eq!(
            verify_password(&hash, "wrong").unwrap_err(),
            IdentityError::WrongPassword
        );
    }

    #[test]
    fn verify_password_rejects_malformed_hash() {
        let err = verify_password("not-a-hash", "anything").unwrap_err();
        assert!(matches!(err, IdentityError::Verify(_)));
    }
}
