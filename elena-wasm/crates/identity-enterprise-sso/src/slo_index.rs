//! IdP-initiated SLO bookkeeping — the `(IdP, NameID, SessionIndex)`
//! → `wasmos_auth::SessionId` map the SP consults when the IdP posts
//! a `LogoutRequest`.
//!
//! # Why the SP needs this map
//!
//! A SAML `LogoutRequest` names the session to tear down by
//! `<NameID>` + optional `<SessionIndex>` — the SAML assertion
//! identifiers, NOT the SP-side session id. Without a reverse index
//! the SP can't correlate an inbound LogoutRequest with the
//! `wasmos_auth::Session` that ACS minted for that user + assertion.
//!
//! Every `POST /identity/saml/{name}/acs` insert records the tuple
//! (see [`crate::routes::acs_handler`]); every
//! `POST /identity/saml/{name}/slo` LogoutRequest lookup takes it (see
//! [`crate::routes::slo_handler`]).
//!
//! # Multi-session lookup
//!
//! SAML lets an SP omit `SessionIndex` from a LogoutRequest —
//! "log out every session for this NameID". The trait's
//! [`SamlSessionIndex::take_matching`] method takes an optional
//! `session_index` for this reason: `None` = every session for the
//! `(issuer, name_id)`; `Some(idx)` = the one session whose
//! `SessionIndex` matches, at most.
//!
//! # Storage
//!
//! [`InMemorySamlSessionIndex`] is the default backing — a single
//! `RwLock<HashMap>` per adapter, fine for `vela dev`. Production
//! deployments should wire a shared backing (Redis, durable KV,
//! whichever store already holds the wasmos-auth sessions) so
//! multi-node deployments don't leak session index entries when a
//! request lands on a node other than the one that minted the ACS
//! session.

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::RwLock;

use wasmos_auth::SessionId;

/// Composite key: the tuple SAML's `LogoutRequest` names sessions by.
///
/// `issuer` is the IdP entity id (the value we stamped on
/// `PrincipalRecord.issuer` as `saml:{issuer}` — the raw entity id is
/// what the LogoutRequest's `<Issuer>` element carries, so we key by
/// that form here to keep the lookup shape symmetric with what
/// `saml-rs` returns from `LogoutRequest::issuer()`).
///
/// `session_index` is `None` on inserts (see
/// [`SamlSessionIndex::insert`]) — the ACS handler stashes the
/// AuthnStatement's `SessionIndex` if present, otherwise the entry is
/// keyed by NameID alone and matched by `None` on lookup.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SamlSessionKey {
    pub issuer: Arc<str>,
    pub name_id: Arc<str>,
    pub session_index: Option<Arc<str>>,
}

impl SamlSessionKey {
    /// Build a key. Passthrough constructor to keep call sites terse.
    #[must_use]
    pub fn new(
        issuer: impl Into<Arc<str>>,
        name_id: impl Into<Arc<str>>,
        session_index: Option<impl Into<Arc<str>>>,
    ) -> Self {
        Self {
            issuer: issuer.into(),
            name_id: name_id.into(),
            session_index: session_index.map(Into::into),
        }
    }
}

/// The reverse-index abstraction the routes talk to. See file-level
/// docs for what `take_matching`'s `session_index: None` argument
/// means (log out every session for the NameID).
#[async_trait::async_trait]
pub trait SamlSessionIndex: Send + Sync {
    /// Record that `sid` was minted for `key`. Called from the ACS
    /// handler after a successful SSO round-trip. Multiple sessions
    /// can share a NameID (same user, different browsers) — the store
    /// MUST accumulate rather than overwrite.
    async fn insert(&self, key: SamlSessionKey, sid: SessionId);

    /// Look up + remove every session matching `(issuer, name_id)` and
    /// (when `Some`) `session_index`. `None` in `session_index` on the
    /// argument means "match every session for the NameID regardless
    /// of SessionIndex" — the semantic SAML LogoutRequest attaches to
    /// an omitted `<SessionIndex>` element. Returns the removed session
    /// ids so the caller can `SessionStore::revoke` each one.
    async fn take_matching(
        &self,
        issuer: &str,
        name_id: &str,
        session_index: Option<&str>,
    ) -> Vec<SessionId>;
}

/// In-memory default. One `RwLock<HashMap>` per adapter — bounded by
/// the number of live SAML sessions the SP holds concurrently. Good
/// enough for `vela dev` + single-node production; multi-node wants
/// a shared backing (see file-level docs).
#[derive(Debug, Default)]
pub struct InMemorySamlSessionIndex {
    inner: RwLock<HashMap<SamlSessionKey, Vec<SessionId>>>,
}

#[async_trait::async_trait]
impl SamlSessionIndex for InMemorySamlSessionIndex {
    async fn insert(&self, key: SamlSessionKey, sid: SessionId) {
        self.inner.write().await.entry(key).or_default().push(sid);
    }

    async fn take_matching(
        &self,
        issuer: &str,
        name_id: &str,
        session_index: Option<&str>,
    ) -> Vec<SessionId> {
        let mut guard = self.inner.write().await;
        let mut taken = Vec::new();
        // Walk every stored key — the map is small (bounded by live
        // sessions) so a scan is cheaper than maintaining a second
        // NameID-only index. Collect the matching keys separately from
        // the removal to avoid a borrow-checker fight while iterating.
        let matching: Vec<SamlSessionKey> = guard
            .keys()
            .filter(|k| {
                k.issuer.as_ref() == issuer
                    && k.name_id.as_ref() == name_id
                    && match (session_index, k.session_index.as_deref()) {
                        // No SessionIndex on the request = log out
                        // every session for this NameID. This mirrors
                        // the SAML core §3.7.2 semantic — "if the
                        // requester wishes to terminate all sessions,
                        // it MAY omit any SessionIndex elements".
                        (None, _) => true,
                        // Both present: exact match.
                        (Some(want), Some(have)) => want == have,
                        // Request specifies an index but the entry
                        // has none — no match; the SP recorded no
                        // SessionIndex at ACS time so it can't confirm
                        // the requested one is what we minted.
                        (Some(_), None) => false,
                    }
            })
            .cloned()
            .collect();
        for key in matching {
            if let Some(sids) = guard.remove(&key) {
                taken.extend(sids);
            }
        }
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sid(s: &str) -> SessionId {
        // `SessionId` is a `pub struct` with a `pub String` field —
        // constructing one directly is the terse test-only path (the
        // production path always goes through the SessionStore).
        SessionId(s.to_string())
    }

    #[tokio::test]
    async fn insert_then_take_by_name_id_and_session_index() {
        let idx = InMemorySamlSessionIndex::default();
        let key = SamlSessionKey::new("idp", "alice@example.com", Some("sess-1"));
        let sid = sid("alice-1");
        idx.insert(key.clone(), sid.clone()).await;

        let taken = idx
            .take_matching("idp", "alice@example.com", Some("sess-1"))
            .await;
        assert_eq!(taken.len(), 1);
        // A second take returns nothing — the first take consumed.
        assert!(idx
            .take_matching("idp", "alice@example.com", Some("sess-1"))
            .await
            .is_empty());
    }

    #[tokio::test]
    async fn take_without_session_index_matches_every_entry_for_name_id() {
        let idx = InMemorySamlSessionIndex::default();
        idx.insert(
            SamlSessionKey::new("idp", "alice@example.com", Some("sess-1")),
            sid("alice-1"),
        )
        .await;
        idx.insert(
            SamlSessionKey::new("idp", "alice@example.com", Some("sess-2")),
            sid("alice-2"),
        )
        .await;
        idx.insert(
            SamlSessionKey::new("idp", "bob@example.com", Some("sess-3")),
            sid("bob-1"),
        )
        .await;

        // No SessionIndex = every session for alice.
        let taken = idx
            .take_matching("idp", "alice@example.com", None)
            .await;
        assert_eq!(taken.len(), 2);
        // Bob's session must remain — different NameID.
        let bob = idx
            .take_matching("idp", "bob@example.com", Some("sess-3"))
            .await;
        assert_eq!(bob.len(), 1);
    }

    #[tokio::test]
    async fn take_with_session_index_does_not_match_a_none_entry() {
        // If ACS didn't record a SessionIndex (the assertion carried
        // no AuthnStatement/SessionIndex), a LogoutRequest that names
        // a specific SessionIndex can't match — we can't confirm the
        // one we minted is the one the IdP names.
        let idx = InMemorySamlSessionIndex::default();
        idx.insert(
            SamlSessionKey::new("idp", "alice@example.com", None::<Arc<str>>),
            sid("alice-1"),
        )
        .await;
        let taken = idx
            .take_matching("idp", "alice@example.com", Some("sess-1"))
            .await;
        assert!(taken.is_empty());
    }

    #[tokio::test]
    async fn take_matches_none_entry_when_request_omits_session_index() {
        // The mirror case: the assertion had no SessionIndex, and the
        // LogoutRequest also omits SessionIndex — the "log out every
        // session for this NameID" fallback path matches.
        let idx = InMemorySamlSessionIndex::default();
        idx.insert(
            SamlSessionKey::new("idp", "alice@example.com", None::<Arc<str>>),
            sid("alice-1"),
        )
        .await;
        let taken = idx
            .take_matching("idp", "alice@example.com", None)
            .await;
        assert_eq!(taken.len(), 1);
    }

    #[tokio::test]
    async fn different_issuer_never_matches() {
        // (issuer, name_id) is the tuple — a different IdP's LogoutRequest
        // for the same NameID must not tear down sessions minted by our
        // configured IdP.
        let idx = InMemorySamlSessionIndex::default();
        idx.insert(
            SamlSessionKey::new("idp-a", "alice@example.com", Some("sess-1")),
            sid("alice-1"),
        )
        .await;
        let taken = idx
            .take_matching("idp-b", "alice@example.com", Some("sess-1"))
            .await;
        assert!(taken.is_empty());
    }
}
