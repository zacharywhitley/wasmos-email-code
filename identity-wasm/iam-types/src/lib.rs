//! Host-side Rust mirrors of the `wasmos:identity/types` WIT contract.
//!
//! The WIT package at `../wit/types.wit` remains the source of truth
//! for identity records and their semantics; this crate concretises
//! the same shapes as native Rust types so wasmos consumers can move
//! them across service boundaries without going through a wit-bindgen
//! expansion.
//!
//! Every type in this module is a 1:1 mirror of a WIT record, enum, or
//! variant. Field names use Rust snake_case; where the WIT spelling
//! differed (kebab-case in the WIT syntax), the mirror preserves the
//! semantic meaning verbatim. Rustdoc references the corresponding WIT
//! item so a future WIT schema evolution can grep here for consumers
//! that need updating.
//!
//! Rule 1 (design §41 / WIT §58): identity and executable authority
//! are distinct concepts. Nothing in this crate implies a FortuneCookie
//! capability; capability derivation lives behind the
//! `wasmos:authorization/provider` boundary, not here.

#![deny(missing_docs)]

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Stable opaque identifier for a principal.
///
/// Mirrors WIT `type principal-id = string`. Consumers MUST NOT derive
/// semantics from the textual representation (WIT §7.1).
pub type PrincipalId = String;

/// Identifier of a provider registered with the provider-registry.
///
/// Mirrors WIT `type provider-id = string`.
pub type ProviderId = String;

/// Server-side session identifier.
///
/// Mirrors WIT `type session-id = string` (§15).
pub type SessionId = String;

/// Credential identifier.
///
/// Mirrors WIT `type credential-id = string` (§13). Refers to
/// credential metadata; raw credential material is never exposed
/// through the runtime API.
pub type CredentialId = String;

/// Application / OAuth client identifier.
///
/// Mirrors WIT `type application-id = string` (§19).
pub type ApplicationId = String;

/// A wall-clock timestamp in seconds since the Unix epoch.
///
/// Mirrors WIT `type timestamp = u64`. Higher-precision variants may
/// be added later without changing this contract.
pub type Timestamp = u64;

/// The kind of entity a principal represents.
///
/// Mirrors WIT `enum principal-kind`. AI-agent principals are
/// modelled as `Service` at this layer; the human ↔ AI distinction is
/// carried in delegation records maintained by FortuneCookie (§24).
///
/// Serde uses kebab-case so JSON representations match the WIT
/// spelling verbatim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrincipalKind {
    /// A natural person.
    Human,
    /// A service account or bot.
    Service,
    /// A workload / component identity (see wasmos-workload-identity).
    Workload,
    /// A device identity (e.g. hardware appliance).
    Device,
    /// A principal originating from an external federated IdP whose
    /// canonical kind is unknown or does not fit the others.
    External,
}

/// Free-form directory attribute.
///
/// Mirrors WIT `record attribute`. Multi-valued to match the shape of
/// upstream LDAP / Entra / Kanidm attributes without imposing a
/// schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attribute {
    /// Attribute name (e.g. `mail`, `dept`).
    pub name: String,
    /// Attribute values. Multi-valued because upstream sources are.
    pub values: Vec<String>,
}

/// The minimal externally observable identity of a principal.
///
/// Mirrors WIT `record principal`. Attributes are directory metadata
/// (mail, dept, phone, …). Claims, authorities, and authentication
/// evidence are attached only to the [`AuthenticatedPrincipal`] (§9)
/// — they are never implicit properties of the principal itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Principal {
    /// Opaque identifier. See [`PrincipalId`].
    pub id: PrincipalId,
    /// What kind of entity this represents.
    pub kind: PrincipalKind,
    /// Optional human-facing display name.
    pub display_name: Option<String>,
    /// Directory attributes carried alongside the identity.
    pub attributes: Vec<Attribute>,
}

/// An asserted fact about the principal (e.g. `email = jane@example.org`).
///
/// Mirrors WIT `record claim`. A claim does not imply authorization
/// (§8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    /// Claim name (namespace + key, e.g. `oidc:email`).
    pub name: String,
    /// Claim values.
    pub values: Vec<String>,
}

/// Authorization-related information supplied by an identity provider.
///
/// Mirrors WIT `record authority`. Kept namespaced because the meaning
/// of bare tokens like `admin` is provider-specific (§35).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Authority {
    /// Namespace the authority is scoped to (e.g. `kanidm:groups`).
    pub namespace: String,
    /// Authority name.
    pub name: String,
    /// Authority values (roles, scopes, memberships).
    pub values: Vec<String>,
}

/// How a principal authenticated in this session (§9).
///
/// Mirrors WIT `record authentication-context`. `methods` uses
/// AMR-style strings (`pwd`, `webauthn`, `mfa`, `mtls`, `pkey`, …).
/// `assurance_level` follows the NIST / eIDAS-style label the provider
/// asserts (`aal1`, `aal2`, `substantial`, …) when known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthenticationContext {
    /// Which provider authenticated the principal.
    pub provider: ProviderId,
    /// AMR-style authentication method identifiers.
    pub methods: Vec<String>,
    /// NIST / eIDAS-style assurance label when known.
    pub assurance_level: Option<String>,
    /// When the authentication event happened.
    pub authenticated_at: Timestamp,
}

/// Provenance record for a piece of authentication evidence.
///
/// Mirrors WIT `record evidence` (§9, §31). The token, assertion, or
/// credential-verification event that supports the authentication.
/// Consumers MAY re-verify evidence independently.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    /// Issuer of the evidence (e.g. an OIDC issuer URL).
    pub issuer: String,
    /// Subject the evidence identifies (usually an opaque id).
    pub subject: String,
    /// When the evidence was issued.
    pub issued_at: Option<Timestamp>,
    /// When the evidence expires.
    pub expires_at: Option<Timestamp>,
    /// Kind of credential the evidence originated from
    /// (`jwt`, `webauthn-assertion`, `saml-response`, …).
    pub credential_kind: Option<String>,
    /// Provider-specific evidence identifier (e.g. a `jti`).
    pub evidence_id: Option<String>,
}

/// The normalized authenticated result — the primary boundary type
/// between IAM and FortuneCookie (§9).
///
/// Mirrors WIT `record authenticated-principal`. FortuneCookie
/// consumes this verbatim and never reaches behind it into
/// provider-specific data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthenticatedPrincipal {
    /// The underlying principal.
    pub principal: Principal,
    /// How the principal authenticated.
    pub authn: AuthenticationContext,
    /// Claims asserted about the principal.
    pub claims: Vec<Claim>,
    /// Authorities the provider attaches (roles, groups, scopes).
    pub authorities: Vec<Authority>,
    /// Evidence chain supporting the authentication.
    pub evidence: Vec<Evidence>,
}

/// Structured error surface for runtime IAM operations (§40).
///
/// Mirrors WIT `variant iam-error`. Interfaces are encouraged to use
/// this over `result<T, string>` once the design matures. Provider-
/// specific diagnostic detail may be carried in message payloads but
/// MUST NOT contain secrets.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IamError {
    /// The requested principal / credential / resource does not exist.
    #[error("not found")]
    NotFound,
    /// Malformed or semantically invalid request.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// The caller is not authenticated.
    #[error("unauthenticated")]
    Unauthenticated,
    /// The caller is authenticated but forbidden.
    #[error("forbidden")]
    Forbidden,
    /// Credential / token / session has expired.
    #[error("expired")]
    Expired,
    /// Credential / token / session has been revoked.
    #[error("revoked")]
    Revoked,
    /// The requested operation is not supported by this provider.
    #[error("unsupported")]
    Unsupported,
    /// A conflicting state prevents the operation (e.g. duplicate id).
    #[error("conflict")]
    Conflict,
    /// The caller is being rate-limited.
    #[error("rate limited")]
    RateLimited,
    /// The provider is temporarily unavailable.
    #[error("temporarily unavailable")]
    TemporarilyUnavailable,
    /// The provider failed with a provider-defined reason.
    #[error("provider failure: {0}")]
    ProviderFailure(String),
    /// A storage backend error propagated up.
    #[error("storage failure: {0}")]
    StorageFailure(String),
    /// A cryptographic operation failed.
    #[error("crypto failure: {0}")]
    CryptoFailure(String),
    /// Internal / uncategorised failure. Message is for logs only —
    /// never surface verbatim to end users.
    #[error("internal: {0}")]
    Internal(String),
}
