//! `identity-passkeys` — Vela adapter for the sibling `passkey-server` crate.
//!
//! Peer to the four Phase-1 identity providers per [D-015](../../../docs/decisions.md#d-015)
//! and PLAN.md §14.4.B. Ships alongside `identity-local`, `identity-oidc`,
//! and `identity-enterprise-sso`; every one of them lands the WebAuthn /
//! OIDC / SAML / dev-local flow behind the same `wasmos_auth::PrincipalRecord`
//! shape so downstream handlers do not branch on the provider.
//!
//! # The reconciliation this crate exists to perform
//!
//! `passkey-server`'s [`passkey_server::Principal`] carries the session
//! machinery inline:
//!
//! ```text
//! Principal { id, session_id, expires_at_ms, credential_id, claims }
//! ```
//!
//! Vela's WIT `principal` type ([`wasmos_auth::PrincipalRecord`]) is
//! deliberately narrower — identity is separate from authority and from
//! session state per D-016 §"Authority is separate from identity profile
//! data":
//!
//! ```text
//! PrincipalRecord { id, kind, issuer, claims: Option<Vec<PrincipalClaim>> }
//! ```
//!
//! The mapping this adapter settles on:
//!
//! | passkey-server field       | PrincipalRecord field                     |
//! |----------------------------|-------------------------------------------|
//! | `principal.id`             | `id`                                      |
//! | (kind is implicit)         | `kind = PrincipalKind::HumanUser`         |
//! | (issuer is implicit)       | `issuer = "passkeys:{rp_id}"`             |
//! | `credential_id`            | claim `{ uri: "credential_id", value: <as-provided by passkey-server: base64url of raw bytes> }` |
//! | `expires_at_ms`            | claim `{ uri: "session_expires_at_ms", value: <decimal string> }` |
//! | `session_id`               | consumed by [`SessionBridgeStore`] — the passkey session id IS the wasmos session id in the bridge, so it does not re-appear as a claim. |
//! | `principal.claims` (bag)   | folded into `claims`, one `PrincipalClaim` per entry, `uri = "passkeys:{key}"` prefix to avoid collisions with the two above and with claims from a peer provider. |
//!
//! `From<passkey_server::Principal>` is context-free — it stamps
//! `issuer = "passkeys"` because the raw `Principal` does not carry the
//! configured RP id. Callers that hold a [`PasskeyAdapter`] use
//! [`PasskeyAdapter::project`] instead — it plugs the adapter's configured
//! `rp_id` into the issuer as `"passkeys:{rp_id}"`, matching the WIT
//! interface's advice that a `principal.id` is unique within its issuer
//! but not globally.
//!
//! # Session bridge
//!
//! `passkey-server` and `wasmos-auth` each own a session table. Running
//! two independent tables would mean revocation on one side does not
//! invalidate the other, and every passkey lookup would need to be
//! double-checked. This crate ships [`SessionBridgeStore`], a
//! [`passkey_server::SessionBackend`] implementation that persists
//! passkey sessions into a [`wasmos_auth::SessionStore`]. There is ONE
//! session table; the passkey routes and the Vela middleware read the
//! same rows.
//!
//! # Revocation hook
//!
//! [`PasskeyAdapter::wire_revocation`] installs a hook via
//! `passkey_server::AuthState::install_revocation_hook`. When a session
//! is revoked (explicit logout, admin revoke) the hook fires AFTER the
//! backend has removed the session — so the SessionStore is already
//! clean; the hook is the observer channel for downstream subsystems
//! that need to react (audit sinks, WebSocket bridges, in-memory
//! caches). Per D-015 §"Five separate concerns" revocation is its own
//! concern that `logout` participates in; the hook is that concern's
//! wire.
//!
//! # What this crate does NOT do
//!
//! - Own the WebAuthn ceremony itself. `passkey_server` does that;
//!   this crate is a projection layer.
//! - Enforce authorization. `wasmos_auth::RuntimeAuth` +
//!   `@vela/authz-*` handle that at the route boundary.
//! - Populate identity profile data (email, display name).
//!   `principal.claims` is opt-in per D-016 §"Authority is separate
//!   from identity profile data"; a directory service call is a
//!   separate concern.

#![deny(rust_2018_idioms)]

pub mod adapter;
pub mod mapping;
pub mod session_bridge;

// Opt-in — see `crate::pkcs11_adapter` module docs and
// `crates/identity-passkeys/README.md` §"PKCS#11-mode (opt-in)".
// Off by default; requires the sibling `pkcs11-webauthn-adapter`
// checkout at `../../../pkcs11-webauthn-adapter/`.
#[cfg(feature = "pkcs11-webauthn")]
pub mod pkcs11_adapter;

pub use adapter::{
    install_passkeys, PasskeyAdapter, PasskeyAdapterConfig, PasskeyAdapterError, RevocationSink,
};
pub use mapping::{
    project_principal, principal_to_record, PasskeyProjection, PASSKEY_ISSUER_PREFIX,
};
pub use session_bridge::SessionBridgeStore;

// Re-export the passkey-server types callers need to configure the
// adapter without a second `use passkey_server::...` import.
pub use passkey_server::{
    AuthedPrincipal, InMemorySessionBackend, PasskeyConfig, PasskeyState,
    Principal as PasskeyPrincipal, PrincipalId as PasskeyPrincipalId,
    SessionBackend as PasskeySessionBackend, SessionId as PasskeySessionId,
};
