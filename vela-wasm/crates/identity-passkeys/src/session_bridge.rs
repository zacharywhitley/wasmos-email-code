//! `passkey_server::SessionBackend` ↔ `wasmos_auth::SessionStore`
//! bridge.
//!
//! The two crates each define their own "session table" abstraction:
//!
//! * `passkey_server::SessionBackend` — bearer-token-shaped;
//!   `store(Principal) -> SessionId` / `lookup(&SessionId, now_ms) ->
//!   Option<Principal>` / `revoke(&SessionId) -> Result<(), _>` /
//!   `revoke_all_for_principal(&PrincipalId) -> Result<(), _>`.
//! * `wasmos_auth::SessionStore` — cookie-shaped;
//!   `insert(Session) -> Result<SessionId, _>` / `get(&SessionId,
//!   now_ms) -> Option<Session>` / `revoke(&SessionId)`.
//!
//! Running the two side-by-side would double-book every session and
//! split revocation into two places. This bridge collapses them —
//! [`SessionBridgeStore`] IS a `passkey_server::SessionBackend`
//! backed by a `wasmos_auth::SessionStore`. There is one table on
//! disk; the passkey ceremony writes to it and the Vela session
//! middleware reads from it.
//!
//! # Two shapes, one row
//!
//! Every insert routes through [`crate::mapping::project_principal`]
//! (see `mapping.rs`). The session id, session expiry, and credential
//! id are packed onto the [`wasmos_auth::Session`] and its
//! [`wasmos_auth::PrincipalRecord`]:
//!
//! * `Session.principal` = `project_principal(passkey_principal, rp_id)`.
//! * `Session.expires_at_ms` = `passkey_principal.expires_at_ms`.
//! * `Session.revocation_id` = the credential id (b64url) if present,
//!   otherwise the (pre-store) session id string — the natural handle
//!   for a passkey revocation channel per D-015 §"Revocation
//!   defaults".
//!
//! Lookup does the inverse — reads the [`wasmos_auth::Session`] and
//! reconstitutes a `passkey_server::Principal`. The two well-known
//! claims (`credential_id`, `session_expires_at_ms`) round-trip
//! cleanly; passkey-server callers see the same shape they wrote.
//!
//! # `revoke_all_for_principal`
//!
//! Not directly supported by `wasmos_auth::SessionStore` (which only
//! surfaces `revoke(&SessionId)`). The bridge tracks a
//! principal-id → set-of-session-ids index in memory so
//! `revoke_all_for_principal` walks the index and calls
//! `store.revoke` for each. The index is best-effort — it lives on
//! the bridge instance, not on the store, so a bridge restart drops
//! it. Callers that need durable multi-session logout wire an
//! external index (per-user session table in their own DB).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex;

use passkey_server::{
    BackendError as PkBackendError, Principal as PkPrincipal, PrincipalId as PkPrincipalId,
    SessionBackend as PkSessionBackend, SessionId as PkSessionId,
};
use wasmos_auth::{
    PrincipalClaim, Session, SessionError, SessionId as WasmosSessionId, SessionStore,
};

use crate::mapping::project_principal;

/// A `passkey_server::SessionBackend` that persists sessions into a
/// `wasmos_auth::SessionStore`.
///
/// Clone-able: internally an `Arc<Inner>` so the backend can be shared
/// between the passkey router and the Vela session middleware without
/// double-booking state.
#[derive(Clone)]
pub struct SessionBridgeStore {
    inner: Arc<Inner>,
}

struct Inner {
    store: Arc<dyn SessionStore>,
    /// RP id stamped onto every projected `PrincipalRecord.issuer`.
    /// See `mapping::project_principal`.
    rp_id: String,
    /// principal_id → { session_ids } index for
    /// `revoke_all_for_principal`. Best-effort; see module docstring.
    per_principal: Mutex<HashMap<String, HashSet<WasmosSessionId>>>,
}

impl SessionBridgeStore {
    /// Build a bridge over the given [`SessionStore`], stamping
    /// `rp_id` into the projected `PrincipalRecord.issuer` for every
    /// insert.
    #[must_use]
    pub fn new(store: Arc<dyn SessionStore>, rp_id: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                rp_id: rp_id.into(),
                per_principal: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Access the underlying [`SessionStore`] — useful for tests /
    /// callers that need to punch through the bridge to the raw
    /// storage layer.
    #[must_use]
    pub fn inner_store(&self) -> Arc<dyn SessionStore> {
        Arc::clone(&self.inner.store)
    }
}

#[async_trait]
impl PkSessionBackend for SessionBridgeStore {
    async fn store(&self, principal: PkPrincipal) -> Result<PkSessionId, PkBackendError> {
        let expires_at_ms = principal.expires_at_ms;
        let revocation_id: Arc<str> = principal
            .credential_id
            .as_deref()
            .map_or_else(|| Arc::from(principal.session_id.as_str()), Arc::from);
        let principal_id_str = principal.id.as_str().to_owned();
        let record = project_principal(principal, &self.inner.rp_id);

        let session = Session {
            principal: record,
            expires_at_ms,
            revocation_id,
        };
        let sid = self
            .inner
            .store
            .insert(session)
            .await
            .map_err(session_err_to_backend)?;

        // Update the per-principal index used by
        // `revoke_all_for_principal`.
        self.inner
            .per_principal
            .lock()
            .await
            .entry(principal_id_str)
            .or_default()
            .insert(sid.clone());

        Ok(PkSessionId::new(sid.0))
    }

    async fn lookup(&self, sid: &PkSessionId, now_ms: u64) -> Option<PkPrincipal> {
        let wasmos_sid = WasmosSessionId(sid.as_str().to_owned());
        let session = self.inner.store.get(&wasmos_sid, now_ms).await?;
        Some(reconstitute(session, wasmos_sid))
    }

    async fn revoke(&self, sid: &PkSessionId) -> Result<(), PkBackendError> {
        let wasmos_sid = WasmosSessionId(sid.as_str().to_owned());
        // `SessionStore::revoke` is idempotent (no `Result`), so we
        // have no way to distinguish "was present" from "was not". We
        // could pre-check via `get`, but that adds a race window and
        // `revoke` in the passkey trait is idempotent from the
        // caller's perspective too. So: unconditionally return
        // `Ok(())` here, mirroring `wasmos_auth::SessionStore`'s
        // idempotency. The `NotFound` variant of `BackendError`
        // remains for backends whose native primitive distinguishes.
        self.inner.store.revoke(&wasmos_sid).await;
        // Prune the per-principal index — walk every entry and drop
        // this sid. Cheap for the modest cardinalities auth session
        // tables see; a caller with many-thousands-per-user hot
        // principals wires an external index instead.
        let mut idx = self.inner.per_principal.lock().await;
        idx.retain(|_, sids| {
            sids.remove(&wasmos_sid);
            !sids.is_empty()
        });
        Ok(())
    }

    async fn revoke_all_for_principal(
        &self,
        principal_id: &PkPrincipalId,
    ) -> Result<(), PkBackendError> {
        let sids = {
            let mut idx = self.inner.per_principal.lock().await;
            idx.remove(principal_id.as_str()).unwrap_or_default()
        };
        for sid in sids {
            self.inner.store.revoke(&sid).await;
        }
        Ok(())
    }
}

/// Rebuild a `passkey_server::Principal` from a stored
/// `wasmos_auth::Session`. Inverse of the projection performed by
/// [`crate::mapping::project_principal`]; the two well-known claims
/// (`credential_id`, `session_expires_at_ms`) drive the reverse hop
/// so the shape passkey-server callers see is byte-identical to what
/// they passed in.
fn reconstitute(session: Session, sid: WasmosSessionId) -> PkPrincipal {
    let claims = session.principal.claims.unwrap_or_default();
    let credential_id = claim_value(&claims, "credential_id").map(std::borrow::ToOwned::to_owned);
    // Recover the passkey-side claims bag from anything under the
    // "passkeys:" passthrough prefix. Everything else is a Vela
    // internal (session_expires_at_ms) or foreign — drop.
    let mut passkey_claims = std::collections::BTreeMap::new();
    for c in &claims {
        if let Some(rest) = c.uri.strip_prefix("passkeys:") {
            passkey_claims.insert(rest.to_owned(), c.value.to_string());
        }
    }
    PkPrincipal {
        id: PkPrincipalId::new(session.principal.id.as_ref()),
        session_id: PkSessionId::new(sid.0),
        expires_at_ms: session.expires_at_ms,
        credential_id,
        claims: passkey_claims,
    }
}

fn claim_value<'a>(claims: &'a [PrincipalClaim], uri: &str) -> Option<&'a str> {
    claims
        .iter()
        .find(|c| &*c.uri == uri)
        .map(|c| c.value.as_ref())
}

fn session_err_to_backend(e: SessionError) -> PkBackendError {
    PkBackendError::Storage(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wasmos_auth::session::MemorySessionStore;

    fn mk_principal(id: &str) -> PkPrincipal {
        PkPrincipal {
            id: PkPrincipalId::new(id),
            session_id: PkSessionId::new("-"), // overwritten by store
            expires_at_ms: 10_000,
            credential_id: Some("cred-xyz".to_owned()),
            claims: {
                let mut m = std::collections::BTreeMap::new();
                m.insert("tenant".to_owned(), "acme".to_owned());
                m
            },
        }
    }

    fn store() -> Arc<dyn SessionStore> {
        Arc::new(MemorySessionStore::default())
    }

    #[tokio::test]
    async fn store_then_lookup_round_trips_the_principal_shape() {
        let bridge = SessionBridgeStore::new(store(), "vela.dev");
        let sid = bridge.store(mk_principal("alice")).await.unwrap();
        let looked = bridge.lookup(&sid, 5_000).await.expect("session present");
        assert_eq!(looked.id.as_str(), "alice");
        assert_eq!(looked.expires_at_ms, 10_000);
        assert_eq!(looked.credential_id.as_deref(), Some("cred-xyz"));
        assert_eq!(looked.claims.get("tenant").map(String::as_str), Some("acme"));
    }

    #[tokio::test]
    async fn revoke_invalidates_lookup_on_shared_store() {
        let raw_store = store();
        let bridge = SessionBridgeStore::new(Arc::clone(&raw_store), "vela.dev");
        let sid = bridge.store(mk_principal("bob")).await.unwrap();

        // Also readable via the raw wasmos_auth SessionStore (proves
        // it's ONE table, not two).
        let wasmos_sid = WasmosSessionId(sid.as_str().to_owned());
        assert!(raw_store.get(&wasmos_sid, 5_000).await.is_some());

        bridge.revoke(&sid).await.unwrap();
        assert!(bridge.lookup(&sid, 5_000).await.is_none());
        assert!(raw_store.get(&wasmos_sid, 5_000).await.is_none());
    }

    #[tokio::test]
    async fn revoke_all_for_principal_clears_every_session() {
        let bridge = SessionBridgeStore::new(store(), "vela.dev");
        let mut sids = Vec::new();
        for _ in 0..3 {
            sids.push(bridge.store(mk_principal("carol")).await.unwrap());
        }
        // A session for someone else — should survive.
        let other = bridge.store(mk_principal("dan")).await.unwrap();

        bridge
            .revoke_all_for_principal(&PkPrincipalId::new("carol"))
            .await
            .unwrap();

        for sid in &sids {
            assert!(bridge.lookup(sid, 5_000).await.is_none());
        }
        assert!(bridge.lookup(&other, 5_000).await.is_some());
    }

    #[tokio::test]
    async fn expired_session_lookup_returns_none() {
        let bridge = SessionBridgeStore::new(store(), "vela.dev");
        let sid = bridge.store(mk_principal("erin")).await.unwrap();
        assert!(bridge.lookup(&sid, 9_999).await.is_some());
        assert!(bridge.lookup(&sid, 10_000).await.is_none());
    }

    #[tokio::test]
    async fn projected_principal_carries_rp_scoped_issuer() {
        let raw_store = store();
        let bridge = SessionBridgeStore::new(Arc::clone(&raw_store), "vela.dev");
        let sid = bridge.store(mk_principal("frank")).await.unwrap();
        let wasmos_sid = WasmosSessionId(sid.as_str().to_owned());
        let session = raw_store.get(&wasmos_sid, 5_000).await.unwrap();
        assert_eq!(&*session.principal.issuer, "passkeys:vela.dev");
        assert_eq!(&*session.revocation_id, "cred-xyz");
    }
}
