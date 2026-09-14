//! `wasmos-auth` — Rust-side runtime auth crate for Vela.
//!
//! Peer to `wasmos-ui-runtime-core`. Owns the Rust-side counterparts to
//! the `wasmos:auth/identity` and `wasmos:auth/authorization-provider`
//! WIT interfaces (see `wit/deps/wasmos-auth/*.wit`).
//!
//! # Central position
//!
//! Per [D-015](../../../docs/decisions.md#d-015), authentication and
//! authorization are first-class runtime concerns — not middleware every
//! application assembles. This crate is the enforcement point for the
//! *route boundary* the four Phase-1 identity provider adapters
//! (`@vela/identity-local`, `@vela/identity-passkeys`,
//! `@vela/identity-oidc`, `@vela/identity-enterprise-sso`) plug into.
//!
//! # What ships in Phase 1
//!
//! - **[`Principal`]** — the in-process shape mirrors
//!   `wit/deps/wasmos-auth/identity.wit`'s `principal` record. Held on
//!   the request extensions by the session middleware; extracted into
//!   handlers via [`extractor::Principal`].
//! - **[`extractor::Principal`]** — the axum extractor. Mirrors
//!   `passkey-server::AuthedPrincipal`; the passkey provider (PR 4) is a
//!   thin adapter that populates the request extension this reads.
//! - **[`session`] middleware** — server-backed sessions per D-015's
//!   "Secure defaults" (Secure/HttpOnly/SameSite=Strict cookies signed
//!   with an HMAC-SHA256 runtime secret, CSRF token issuance +
//!   validation, PKCE helpers for OIDC-style flows). Holder-carried
//!   FortuneCookie sessions are Phase-2.
//! - **[`require`] macro** — server-side gate for handler bodies. Fails
//!   closed with a `403 Forbidden` (or the caller's chosen response) if
//!   the currently-active [`RuntimeAuth`] provider returns
//!   `Effect::Deny` or an `AuthorizationError`.
//! - **[`RuntimeAuth`] trait** — Rust-side counterpart to the WIT
//!   `authorization-provider` interface. `authorize(request)` +
//!   `derive(authority, restriction)`.
//! - **[`DevProvider`]** — the reference `RuntimeAuth` implementation.
//!   Permissive-by-default; developer-safety-net checks only. Ships
//!   alongside as the sibling of the `AllowAll` capability checker in
//!   `wasmos-ui-runtime-core::capability` for the D-013 mount-time path.
//!
//! # What does NOT ship in Phase 1
//!
//! - Any of the four identity provider adapters — those are PRs 3-6.
//! - The declarative policy DSL — reserved D-017 slot per PLAN.md §14.4.
//! - FortuneCookie wiring — Phase-2 per D-016.
//! - Framework-adapter wrappers (`@wasmos/react` etc.) — not in the
//!   Phase-1 critical path.
//!
//! # Wire compatibility with the WIT interfaces
//!
//! The Rust types in [`types`] are the in-process peer of the generated
//! WIT bindings under `packages/protocol/src/generated/auth.*.mjs`. Any
//! field name / variant tag divergence would break the eventual host
//! shim between this crate and a wasm-hosted provider; the types
//! mirror the WIT shape exactly.

#![deny(rust_2018_idioms)]

pub mod extractor;
pub mod macros;
pub mod provider;
pub mod session;
pub mod types;

pub use extractor::Principal;
pub use provider::{DevProvider, PolicyMap, RuntimeAuth, SharedAuth};
pub use session::{
    Csrf, CsrfError, PkceChallenge, PkceMethod, Session, SessionCookie, SessionError,
    SessionId, SessionLayer, SessionStore, SigningKey,
};
pub use types::{
    AuthError, AuthRequest, AuthorizationDecision, AuthorizationError,
    AuthorizationRequest, Authority, Caveat, ContextEntry, DelegationConstraints,
    Effect, Obligation, PrincipalClaim, PrincipalKind, PrincipalRecord, Restriction,
};
