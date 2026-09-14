//! `identity-enterprise-sso` — Vela's SAML 2.0 SP adapter.
//!
//! The Rust half of `@vela/identity-enterprise-sso`. Sibling of
//! `identity-local` / `identity-passkeys` / `identity-oidc`; all four
//! plug into [`wasmos_auth`] via the shared `SessionLayer` +
//! `PrincipalRecord` shapes (D-015, D-016, PLAN.md §14.4.B).
//!
//! # What ships in PR 6
//!
//! - **[`config::SamlConfig`]** — SP entity id, ACS URL, IdP metadata,
//!   PEM-encoded signing key + cert, `NameIdFormat`, and the
//!   signature-enforcement knobs `require_signed_response` +
//!   `require_signed_assertion` (both **default to `true`**; overrides
//!   are `#[cfg(test)]`-only).
//! - **[`provider::SamlProvider`]** — the parsed provider handle. Wraps
//!   `saml_rs::Saml<Sp>` + the parsed [`saml_rs::IdpDescriptor`] so the
//!   routes don't re-parse metadata per request.
//! - **[`routes::install_saml`]** — installs the three routes the SP
//!   surface needs:
//!   `GET /identity/saml/{provider_name}/metadata` (SP metadata XML;
//!   IdP admins consume it machine-readably),
//!   `GET /identity/saml/{provider_name}/login` (mints an AuthnRequest
//!   and redirects to the IdP over HTTP-Redirect),
//!   `POST /identity/saml/{provider_name}/acs` (assertion consumer —
//!   parses + verifies the SAML Response, mints a
//!   [`wasmos_auth::PrincipalRecord`] + a session in
//!   [`wasmos_auth::SessionStore`], and issues a jwt-wasm-signed
//!   internal session token for downstream boundaries that don't want
//!   to re-check SAML XML).
//! - **[`jwt_bridge`]** — the SAML-assertion-to-session-token bridge
//!   PLAN.md §14.4.B calls out. Signs a compact JWT (Ed25519 / EdDSA)
//!   carrying `{sub, iss, aud, iat, exp}` off the SSO session so
//!   downstream request boundaries can trust the session without
//!   re-parsing SAML XML.
//! - **[`principal`]** — the `SsoSession -> PrincipalRecord` mapping.
//!   Filters attribute statements through a Phase-1 allowlist (`email`,
//!   `display_name`, `groups`) per D-016 §"Authority is separate from
//!   identity profile data" — we do NOT dump every attribute the IdP
//!   returns.
//!
//! # Assertion-validity checks enforced
//!
//! `saml-rs`'s typed `Sp::finish_sso` drives XML-DSIG signature check,
//! `NotBefore` / `NotOnOrAfter` (with the [`config::SamlConfig::clock_skew`]),
//! `Audience` match against the SP entity id, `Recipient` match against
//! the ACS URL, and `InResponseTo` match against the AuthnRequest id
//! (the last is what mitigates response replay when the pending state
//! is stored per-session). Our routes additionally install a per-request
//! [`saml_rs::ReplayCache`] so an assertion id cannot be replayed even
//! within the pending-request TTL. `require_signed_response` /
//! `require_signed_assertion` fail closed on unsigned inputs.
//!
//! # Why SP-initiated only (Phase-1)
//!
//! SP-initiated Web SSO is the CVE-safer default. IdP-initiated SSO
//! (where the IdP posts a `SAMLResponse` to the SP without a prior
//! `AuthnRequest`) has known response-replay classes and requires
//! additional protections (unsolicited-response allowlist, tighter
//! audience checks, out-of-band bootstrapping of the ACS URL). It is
//! deliberately deferred; the `saml-rs::Sp::accept_unsolicited_sso`
//! surface is available if a follow-up PR lands it behind a config
//! flag.
//!
//! # Wire compatibility
//!
//! [`principal::principal_from_sso_session`] mirrors the same
//! [`wasmos_auth::PrincipalRecord`] shape the passkey (PR 4) / OIDC
//! (PR 5) / local (PR 3) adapters populate. `issuer` is stamped
//! `saml:{idp_entity_id}` so the `(issuer, id)` key stays globally
//! unique across providers.

#![deny(rust_2018_idioms)]

pub mod config;
pub mod error;
pub mod jwt_bridge;
pub mod outstanding_slo;
pub mod principal;
pub mod provider;
pub mod routes;
pub mod slo_index;

pub use config::{NameIdFormatSpec, PrivateKey, Certificate, SamlConfig};
pub use error::SamlAdapterError;
pub use jwt_bridge::{JwtBridge, JwtBridgeKey, SessionClaims};
pub use outstanding_slo::{InMemoryOutstandingSloIndex, OutstandingSloIndex};
pub use principal::principal_from_sso_session;
pub use provider::{SamlProvider, SharedSamlProvider};
pub use routes::{install_saml, SamlAppState};
pub use slo_index::{InMemorySamlSessionIndex, SamlSessionIndex, SamlSessionKey};
