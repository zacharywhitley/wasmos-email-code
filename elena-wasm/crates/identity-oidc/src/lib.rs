//! `identity-oidc` — server-side OpenID Connect provider for Vela.
//!
//! One of the four Phase-1 identity provider adapters per D-015 /
//! `docs/vela-auth.md` / PLAN.md §14.4.B (siblings: `identity-local`,
//! `identity-passkeys`, `identity-enterprise-sso`). Landing PR 5.
//!
//! # Scope
//!
//! - **Authorization Code + PKCE** flow only (OAuth 2.1 baseline).
//!   Implicit is deprecated per OAuth 2.1 §9.7 and is refused; hybrid
//!   adds complexity Phase-1 does not need and is left for a follow-up.
//! - **OIDC discovery** via `.well-known/openid-configuration`. Metadata
//!   is cached per issuer for the discovery-recommended TTL (default 1
//!   hour, configurable via [`OidcConfig::metadata_ttl_secs`]).
//! - **`id_token` signature verification** via the sibling
//!   `tegmentum:jwt/tokens@0.1.0` component (`jwt-wasm`, RustCrypto —
//!   no `ring` in the JWT path). Consumed here as a native `rlib`
//!   through the sibling checkout; the same `ops` module the wasm
//!   component's `Guest` impl wraps.
//! - **JWKS caching** per issuer using the discovery-recommended TTL
//!   with a min/max clamp (default `[300s, 3600s]`), refreshed lazily
//!   on kid miss.
//!
//! # Non-goals for Phase 1
//!
//! - Refresh tokens: `[`OidcProvider::exchange_code`]` returns the
//!   id_token + a session-mint; refresh flows land as a follow-up.
//! - RP-initiated OP logout (`end_session_endpoint` redirect): shipped
//!   behind [`OidcConfig::rp_initiated_logout`] as an opt-in flag,
//!   default off; server-side session clear on `POST /logout` always
//!   works.
//! - Dynamic client registration: providers are configured up-front.
//! - `request` / `request_uri` / `claims` parameters: Phase-1 uses
//!   scope-based claim requests only.
//!
//! # Wire compatibility
//!
//! Every principal minted lands on the request extension the
//! [`wasmos_auth::session::session_mw`] middleware also populates —
//! downstream handlers extract via [`wasmos_auth::Principal`]
//! regardless of which of the four Phase-1 providers signed the caller
//! in. See `crates/wasmos-auth/src/extractor.rs`.

#![deny(rust_2018_idioms)]

pub mod cache;
pub mod config;
pub mod discovery;
pub mod error;
pub mod jwks;
pub mod jwt;
pub mod provider;
pub mod routes;
pub mod state_store;
pub mod verify;

pub use config::{OidcConfig, OidcProviderName, DEFAULT_SCOPES};
pub use discovery::{DiscoveryDocument, DiscoveryFetcher};
pub use error::{OidcError, OidcErrorKind};
pub use jwks::{Jwk, Jwks, JwksFetcher};
pub use provider::{
    install_oidc, install_oidc_with_state_store, InstalledOidc, OidcProvider,
    OidcProviderRegistry,
};
pub use routes::{oidc_router, OidcCallbackQuery, PendingFlow};
pub use state_store::{MemoryStateStore, StateStore, StoredFlow};
pub use verify::{verify_id_token, VerifiedIdToken};
