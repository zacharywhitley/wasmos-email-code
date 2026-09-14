//! [`PasskeyAdapter`] — the crate-facing wrapper around
//! `passkey_server::PasskeyState`.
//!
//! Owns:
//!
//! * The configured `rp_id` (used by
//!   [`crate::mapping::project_principal`] to stamp the issuer on
//!   projected `PrincipalRecord`s).
//! * The shared `Arc<dyn wasmos_auth::SessionStore>` (bridged via
//!   [`crate::session_bridge::SessionBridgeStore`] into the
//!   passkey-server backend slot).
//! * An optional [`RevocationSink`] — a callback that fires when
//!   `passkey_server::AuthState` revokes a session. Installed via
//!   [`PasskeyAdapter::wire_revocation`] and forwarded through
//!   `passkey_server::AuthState::install_revocation_hook`.
//!
//! # Route mounting
//!
//! [`install_passkeys`] is the one-line integration point. It nests
//! the four passkey ceremony routes at
//! `/identity/passkeys/{register,assert}/{begin,finish}` on the
//! supplied router. The routes themselves are the unchanged
//! `passkey_server::router::<S>()` — this adapter does not
//! re-implement any WebAuthn logic.
//!
//! # Session extension write-back
//!
//! The task brief mentions "decorate the response side to stash the
//! `PrincipalRecord` on request extensions after `assert/finish`
//! succeeds." In this crate's design, the SessionBridgeStore writes
//! the projected `PrincipalRecord` into the shared
//! `wasmos_auth::SessionStore` at mint time. Subsequent requests
//! read that record through the ordinary `wasmos_auth::session_mw`
//! (see `wasmos-auth/src/session.rs`) once the client presents the
//! session cookie. No custom post-response wrapping is needed — the
//! bridge is the write-back point. See the module docstring for the
//! two-shapes-one-row invariant that makes this work.

use std::sync::Arc;

use axum::extract::FromRef;
use axum::Router;

use passkey_server::{AuthState, PasskeyConfig, PasskeyState};
use wasmos_auth::SessionStore;

use crate::session_bridge::SessionBridgeStore;

/// Callback fired after a passkey session is revoked. The `session_id`
/// argument is the token that was revoked; the callback runs AFTER the
/// backend removal so downstream observers see a consistent state
/// (session is gone, lookup returns `None`).
///
/// Type-erased so a caller can plug in any `Fn(&str) + Send + Sync`
/// closure without a generic-parameter cascade through the adapter.
pub type RevocationSink = Arc<dyn Fn(&str) + Send + Sync>;

/// Configuration for the adapter.
///
/// Deliberately narrow — the `passkey_server::PasskeyConfig` is
/// nested rather than flattened so a caller with an already-built
/// config (loaded from env, from a KMS-fetched TOML) does not need to
/// re-shape it.
pub struct PasskeyAdapterConfig {
    /// The upstream passkey-server config (RP id / origin / name /
    /// session TTL).
    pub passkey: PasskeyConfig,
    /// The shared Vela session store. Every provider adapter and the
    /// session middleware read/write the SAME store — a caller who
    /// splits them is outside the supported topology.
    pub session_store: Arc<dyn SessionStore>,
}

/// Errors surfaced when building the adapter. Kept small — the only
/// current failure mode is the underlying `PasskeyState::build`
/// returning a config-validation string.
#[derive(Debug, thiserror::Error)]
pub enum PasskeyAdapterError {
    /// The `passkey_server::PasskeyState::build` call rejected the
    /// config — usually a bad `rp_origin` URL or an empty `rp_id`.
    #[error("passkey-server refused config: {0}")]
    UpstreamConfig(String),
}

/// The crate-facing adapter type. Wraps a
/// `passkey_server::PasskeyState` and carries the two pieces of
/// state the projection needs beyond the raw passkey config: the RP
/// id (for the issuer stamp) and the shared Vela session store.
///
/// Cheaply cloneable — `PasskeyState` is `Arc`-wrapped and this
/// struct only adds two more `Arc`-shaped fields.
#[derive(Clone)]
pub struct PasskeyAdapter {
    /// The passkey-server state; hand this to axum via
    /// `.with_state()` (or embed it in an outer app state and derive
    /// `FromRef`).
    pub state: PasskeyState,
    /// Copy of the RP id kept out-of-band for cheap projection
    /// (`passkey_server::PasskeyState` does not expose `rp_id` on its
    /// public surface).
    rp_id: Arc<str>,
    /// Handle to the shared session store — kept so callers can wire
    /// a `SessionLayer` reading from the same rows the passkey
    /// backend writes.
    session_store: Arc<dyn SessionStore>,
}

impl PasskeyAdapter {
    /// Build the adapter. Wires a [`SessionBridgeStore`] over the
    /// caller-supplied session store and hands it to
    /// `passkey_server::PasskeyState::build` as the backend, so
    /// passkey sessions land in the Vela store.
    pub fn build(cfg: PasskeyAdapterConfig) -> Result<Self, PasskeyAdapterError> {
        let rp_id: Arc<str> = Arc::from(cfg.passkey.rp_id.as_str());
        let bridge = Arc::new(SessionBridgeStore::new(
            Arc::clone(&cfg.session_store),
            cfg.passkey.rp_id.clone(),
        ));
        let state = PasskeyState::build(&cfg.passkey, bridge)
            .map_err(PasskeyAdapterError::UpstreamConfig)?;
        Ok(Self {
            state,
            rp_id,
            session_store: cfg.session_store,
        })
    }

    /// The RP id this adapter was built with.
    #[must_use]
    pub fn rp_id(&self) -> &str {
        &self.rp_id
    }

    /// A handle to the shared session store — useful when the outer
    /// runtime wants to construct a `wasmos_auth::SessionLayer` over
    /// the SAME rows the passkey routes are writing.
    #[must_use]
    pub fn session_store(&self) -> Arc<dyn SessionStore> {
        Arc::clone(&self.session_store)
    }

    /// Access the underlying `passkey_server::AuthState`. Rarely
    /// needed on top of `state.inner()` — kept so the adapter's
    /// public surface is complete.
    #[must_use]
    pub fn auth_state(&self) -> &Arc<AuthState> {
        self.state.inner()
    }

    /// Project a `passkey_server::Principal` onto the RP-scoped
    /// `wasmos_auth::PrincipalRecord` shape. Prefer this over the
    /// context-free `From<passkey_server::Principal>` when adapter
    /// context is available — the resulting record's issuer is
    /// `"passkeys:{rp_id}"` rather than the bare `"passkeys"`.
    #[must_use]
    pub fn project(&self, p: passkey_server::Principal) -> wasmos_auth::PrincipalRecord {
        crate::mapping::project_principal(p, &self.rp_id)
    }

    /// Install a revocation sink. Forwarded through
    /// `passkey_server::AuthState::install_revocation_hook`. The
    /// hook fires AFTER the backend has removed the session, so a
    /// `lookup` inside the sink returns `None`.
    ///
    /// Replaces any previously-installed hook — the upstream
    /// `install_revocation_hook` stores a single `Option<Hook>`, not
    /// a stack. Callers that need multiple observers wire a
    /// fan-out sink and register it once.
    pub async fn wire_revocation(&self, sink: RevocationSink) {
        let hook = std::sync::Arc::new(move |sid: passkey_server::SessionId| {
            sink(sid.as_str());
        });
        self.state.inner().install_revocation_hook(hook).await;
    }
}

/// Mount the four passkey ceremony routes on `router` at
/// `/identity/passkeys`. Delegates to
/// `passkey_server::router::<S>()` — this crate does not
/// re-implement any of the ceremony logic.
///
/// The mount path is fixed (`/identity/passkeys`) so a Vela app that
/// installs several providers gets a predictable route layout
/// (`/identity/local`, `/identity/passkeys`, `/identity/oidc`,
/// `/identity/enterprise-sso`). Callers that need a different prefix
/// nest the returned router themselves.
///
/// The routes exposed on the returned router are:
///
/// | Method | Path                                        |
/// |--------|---------------------------------------------|
/// | POST   | `/identity/passkeys/register/begin`         |
/// | POST   | `/identity/passkeys/register/finish`        |
/// | POST   | `/identity/passkeys/assert/begin`           |
/// | POST   | `/identity/passkeys/assert/finish`          |
pub fn install_passkeys<S>(router: Router<S>) -> Router<S>
where
    PasskeyState: FromRef<S>,
    S: Clone + Send + Sync + 'static,
{
    router.nest("/identity/passkeys", passkey_server::router::<S>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use wasmos_auth::session::MemorySessionStore;

    fn cfg() -> PasskeyAdapterConfig {
        PasskeyAdapterConfig {
            passkey: PasskeyConfig::new("localhost", "http://localhost:8080", "Test", 3_600),
            session_store: Arc::new(MemorySessionStore::default()),
        }
    }

    #[tokio::test]
    async fn adapter_builds_and_exposes_rp_id() {
        let a = PasskeyAdapter::build(cfg()).unwrap();
        assert_eq!(a.rp_id(), "localhost");
    }

    #[tokio::test]
    async fn adapter_rejects_bad_rp_origin() {
        let bad = PasskeyAdapterConfig {
            passkey: PasskeyConfig::new("localhost", "not a url", "Test", 60),
            session_store: Arc::new(MemorySessionStore::default()),
        };
        // Not `unwrap_err()` (PasskeyAdapter isn't `Debug`; a Debug
        // derive would leak the SessionStore trait object's shape).
        // Match on the Err variant instead.
        match PasskeyAdapter::build(bad) {
            Err(PasskeyAdapterError::UpstreamConfig(_)) => {}
            Ok(_) => panic!("expected build to reject bad origin"),
        }
    }

    #[tokio::test]
    async fn project_uses_rp_scoped_issuer() {
        let a = PasskeyAdapter::build(cfg()).unwrap();
        let mut m = std::collections::BTreeMap::new();
        m.insert("tenant".to_owned(), "acme".to_owned());
        let p = passkey_server::Principal {
            id: passkey_server::PrincipalId::new("alice"),
            session_id: passkey_server::SessionId::new("sess"),
            expires_at_ms: 1_700_000_000_000,
            credential_id: Some("QUFB".to_owned()),
            claims: m,
        };
        let rec = a.project(p);
        assert_eq!(&*rec.issuer, "passkeys:localhost");
        assert_eq!(&*rec.id, "alice");
    }

    #[tokio::test]
    async fn revocation_hook_fires_after_backend_removal() {
        let a = PasskeyAdapter::build(cfg()).unwrap();
        let counter = Arc::new(AtomicU32::new(0));
        // `std::sync::Mutex` (not tokio's) so the sync callback can
        // read/write without blocking-inside-async gymnastics.
        let seen_sid: Arc<std::sync::Mutex<Option<String>>> =
            Arc::new(std::sync::Mutex::new(None));
        let counter_clone = Arc::clone(&counter);
        let seen_clone = Arc::clone(&seen_sid);
        a.wire_revocation(Arc::new(move |sid: &str| {
            counter_clone.fetch_add(1, Ordering::SeqCst);
            let mut g = seen_clone.lock().expect("mutex not poisoned");
            *g = Some(sid.to_owned());
        }))
        .await;

        // Mint a session directly through the auth state (skips the
        // WebAuthn ceremony — the test is about the hook, not the
        // ceremony).
        let (sid, _principal) = a
            .auth_state()
            .mint_session("alice", Some("cred-1".to_owned()), 0)
            .await
            .unwrap();

        // Revoke through the auth state's revoke method — this fires
        // the hook.
        assert!(a.auth_state().revoke(sid.as_str()).await);
        assert_eq!(counter.load(Ordering::SeqCst), 1);
        let g = seen_sid.lock().unwrap();
        assert_eq!(g.as_deref(), Some(sid.as_str()));
    }

    #[tokio::test]
    async fn revocation_removes_session_from_shared_store() {
        // Two-shapes-one-row: mint via adapter, then verify the row
        // is present in the wasmos_auth SessionStore, revoke it, and
        // verify the same store sees the row gone.
        let a = PasskeyAdapter::build(cfg()).unwrap();
        let store = a.session_store();

        let (sid, _principal) = a
            .auth_state()
            .mint_session("bob", Some("cred-2".to_owned()), 0)
            .await
            .unwrap();

        let wasmos_sid = wasmos_auth::SessionId(sid.as_str().to_owned());
        assert!(store.get(&wasmos_sid, 1_000).await.is_some());

        assert!(a.auth_state().revoke(sid.as_str()).await);
        assert!(store.get(&wasmos_sid, 1_000).await.is_none());
    }

    #[tokio::test]
    async fn install_passkeys_produces_a_valid_router() {
        let a = PasskeyAdapter::build(cfg()).unwrap();
        // Build a router with PasskeyState as its state and mount
        // the ceremony routes. This purely exercises axum's type
        // machinery — a full HTTP round-trip against a bound
        // authenticator is out of scope for unit tests (see the
        // module docstring's "mock at the passkey-server boundary"
        // note).
        let _router: Router = install_passkeys(Router::<PasskeyState>::new())
            .with_state(a.state.clone());
    }
}
