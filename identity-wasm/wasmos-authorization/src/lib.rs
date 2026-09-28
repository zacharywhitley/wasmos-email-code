//! WasmOS authorization substrate.
//!
//! Design §18–§22, §27 (error taxonomy), and §32 Slice E. Provides the
//! Rust-side [`AuthorizationProvider`] trait wasmos consumers program
//! against: `subject + action + resource + context → decision`. This is
//! deliberately independent of the WIT-level
//! `wasmos:authorization/provider@0.1.0` interface (which carries the
//! FortuneCookie-style `derive` shape returning a capability bundle) —
//! consumers who need a WIT-level check can adapt in a follow-on slice.
//!
//! ## Design invariants encoded here
//!
//! - §18: authorization is independent from authentication. The trait
//!   returns a [`Decision`] (Allow/Deny/Indeterminate), not a role
//!   check.
//! - §19: resources are opaque [`ResourceReference`] tuples of `kind`
//!   plus `id`. WasmOS itself never introspects `kind` — it is
//!   application-defined ("fhir/Patient", "vela/project", ...).
//! - §20: no RBAC assumption. The trait takes an action string plus a
//!   context bag, not `principal.has_role(...)`.
//! - §22: local vs remote providers are both supported behind the same
//!   trait; the [`AuthorizationRegistry`] dispatches by first-match.
//! - §27: [`AuthorizationError`] is a narrow structured enum, not
//!   `String`. `Deny != Error` — a valid Deny travels as
//!   `Ok(AuthorizationDecision { decision: Deny, .. })`.
//! - §29 S6 (authorization failure closed): a provider that returns
//!   `Err(...)` never collapses to Allow. This crate does not perform
//!   that collapse anywhere; the S6 invariant is mechanically covered
//!   by the `tests/basic.rs::test_provider_error_does_not_become_allow`
//!   test.
//!
//! ## What this crate deliberately does NOT ship
//!
//! - A local policy engine. Design §22 explicitly forbids that in this
//!   migration.
//! - A distributed authorization cache. Design §35.
//! - A Zanzibar-style relationship store. Design §35.
//! - A WIT-provider-to-Rust-trait adapter (Slice E.a). **Landed
//!   2026-09-28** — see [`derive_adapter`].
//!
//! ## WIT surfaces
//!
//! `wasmos:authorization@0.1.0` (at
//! `identity-wasm/wit/authorization.wit`) carries two interfaces:
//!
//! - [`provider`] — fortunecookie-derived
//!   `derive(principal, scope-hint) → derived-capabilities`. Capability-
//!   bundle semantics; the Slice E rename preserved verbatim what
//!   `tegmentum:iam/fortunecookie` previously exposed.
//! - [`check`] — Slice E.b addition. Design §18 shape:
//!   `check(request) → decision` with the same `resource-reference`,
//!   `action`, `authorization-context`, `authorization-request`,
//!   `decision`, `authorization-decision`, and `authorization-error`
//!   records this Rust crate exposes. A WIT-level consumer that wants
//!   the §18 check shape binds this interface directly; the Rust trait
//!   already ships the same shape, and adapting between them is a
//!   thin wit-bindgen wrapper (not built here — no consumer yet).
//!
//! Both interfaces live under the same package so a component can
//! implement either or both; consumers select via their world.
//!
//! [`provider`]: https://github.com/tegmentum/wasmos/blob/main/identity-wasm/wit/authorization.wit
//! [`check`]: https://github.com/tegmentum/wasmos/blob/main/identity-wasm/wit/authorization.wit

#![deny(missing_docs)]

use std::collections::BTreeMap;

use async_trait::async_trait;
use thiserror::Error;

pub mod derive_adapter;
pub use derive_adapter::{Capability, CapabilityDeriver, DeriveAdapter, DerivedCapabilities};

/// Re-export of the concrete principal shape from `iam-types`.
///
/// Mirrors the `wasmos:identity/types` WIT record. Slice B.1 shipped a
/// placeholder here while `iam-types` was intentionally empty; the
/// concretisation follow-on (2026-09-28) filled `iam-types` with the
/// full Rust mirrors and this crate now consumes them.
///
/// Consumers that want the fuller `AuthenticatedPrincipal` (which
/// carries authentication context + claims + authorities + evidence)
/// pull it directly from `iam_types`; the authorization boundary
/// takes the minimal `Principal` because §18 explicitly separates
/// authorization from authentication.
pub use iam_types::Principal;

/// An opaque action name, e.g. "read", "delete", "sign-report".
///
/// The wasmos layer does not enumerate legal actions — an application
/// defines its own vocabulary and its authorization provider interprets
/// them. Design §18/§20.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Action(pub String);

impl Action {
    /// Construct an action from anything `Into<String>`.
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// Access the underlying action string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// An opaque reference to the resource under authorization.
///
/// Design §19: wasmos does **not** understand `kind`. The string is
/// application-defined ("fhir/Patient", "vela/project",
/// "dicom://study/123", ...). Only the application's authorization
/// provider needs to interpret it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResourceReference {
    /// Application-defined resource kind. Never interpreted by wasmos.
    pub kind: String,
    /// Application-defined resource identifier.
    pub id: String,
}

impl ResourceReference {
    /// Construct a resource reference.
    pub fn new(kind: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            id: id.into(),
        }
    }
}

/// Free-form key-value context that travels with an authorization
/// request.
///
/// Typical entries include client IP, tenant id, request id, or the
/// UTC time at which the caller evaluated the decision. The provider
/// interprets what it needs — wasmos does not.
///
/// Kept as `BTreeMap<String, String>` for determinism (ordered
/// iteration on `Debug`) and simplicity; if a provider needs richer
/// context, it can encode structured values into the string.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthorizationContext {
    /// The attribute bag.
    pub attributes: BTreeMap<String, String>,
}

impl AuthorizationContext {
    /// Construct an empty context.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a key/value into the context; returns `Self` for
    /// ergonomic chaining.
    pub fn with(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.attributes.insert(key.into(), value.into());
        self
    }
}

/// A single authorization request.
///
/// Design §18: `subject + action + resource + context → decision` is
/// the stable boundary. Callers construct this and hand it to an
/// [`AuthorizationProvider`].
#[derive(Debug, Clone)]
pub struct AuthorizationRequest {
    /// The principal whose authority is being tested.
    pub subject: Principal,
    /// The action the principal wants to perform.
    pub action: Action,
    /// The resource the action is directed at.
    pub resource: ResourceReference,
    /// Free-form request context.
    pub context: AuthorizationContext,
}

impl AuthorizationRequest {
    /// Convenience constructor for tests and simple call sites.
    pub fn new(
        subject: Principal,
        action: impl Into<Action>,
        resource: ResourceReference,
    ) -> Self {
        Self {
            subject,
            action: action.into(),
            resource,
            context: AuthorizationContext::default(),
        }
    }
}

impl From<&str> for Action {
    fn from(name: &str) -> Self {
        Action(name.to_string())
    }
}

impl From<String> for Action {
    fn from(name: String) -> Self {
        Action(name)
    }
}

/// The decision an authorization provider reaches for a request.
///
/// Design §18. `Indeterminate` covers design §22's "provider
/// unavailable / could not reach a decision" state — distinct from
/// `Err` (which is a *failure*, not a *decision*).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// The request is permitted.
    Allow,
    /// The request is denied. This is a *decision*, not an error.
    Deny,
    /// The provider reached no decision (partial data, unreachable
    /// remote, uncached policy). Callers MUST NOT collapse this to
    /// Allow — design invariant S6.
    Indeterminate,
}

/// A full authorization decision, optionally carrying a reason.
///
/// Design §18: reasons are opt-in. This crate's rustdoc guidance and
/// the type's own doc string forbid populating `reason` with policy
/// internals — the field is for user-facing messaging only. Anything
/// that would leak rule ids, tenant separations, or delegation graphs
/// belongs behind a separate audit trail.
#[derive(Debug, Clone)]
pub struct AuthorizationDecision {
    /// The outcome.
    pub decision: Decision,
    /// Optional, user-facing message. MUST NOT contain policy
    /// internals (rule ids, matched attributes, delegation
    /// provenance). Leave `None` unless the caller genuinely needs
    /// to surface an explanation to a human.
    pub reason: Option<String>,
}

impl AuthorizationDecision {
    /// Convenience constructor for an `Allow` decision with no reason.
    pub fn allow() -> Self {
        Self {
            decision: Decision::Allow,
            reason: None,
        }
    }

    /// Convenience constructor for a `Deny` decision with no reason.
    pub fn deny() -> Self {
        Self {
            decision: Decision::Deny,
            reason: None,
        }
    }

    /// Convenience constructor for an `Indeterminate` decision with an
    /// optional short reason (typically "provider offline").
    pub fn indeterminate(reason: impl Into<String>) -> Self {
        Self {
            decision: Decision::Indeterminate,
            reason: Some(reason.into()),
        }
    }
}

/// Structured error surface for authorization failures.
///
/// Design §27: prefer typed errors over stringly-typed ones.
/// Deliberately narrow — an application layer that needs richer
/// telemetry can attach spans / logs at the call site.
///
/// **`Deny != Error`.** A valid Deny travels as
/// `Ok(AuthorizationDecision { decision: Deny, .. })`. This enum only
/// carries genuine execution failures (network, transport, malformed
/// input). Design invariant S6 forbids collapsing these to `Allow`.
#[derive(Debug, Error)]
pub enum AuthorizationError {
    /// The provider could not be reached or was otherwise unavailable.
    #[error("provider unavailable: {0}")]
    ProviderUnavailable(String),

    /// The request itself is malformed (missing required fields,
    /// impossible combinations).
    #[error("invalid request: {0}")]
    InvalidRequest(String),

    /// An internal error inside the provider. Message is for logs
    /// only — do not surface to end users verbatim.
    #[error("internal: {0}")]
    Internal(String),
}

/// The core authorization boundary.
///
/// Design §18. Implementations answer authorization questions. WasmOS
/// itself provides only reference providers ([`AllowAllProvider`],
/// [`DenyAllProvider`]) and the [`AuthorizationRegistry`] dispatcher —
/// real deployment consumes a remote provider (e.g. via a WIT
/// component that binds `wasmos:authorization/provider@0.1.0` and
/// implements `derive` behind an adapter).
#[async_trait]
pub trait AuthorizationProvider: Send + Sync {
    /// Return whether this provider handles the given request.
    ///
    /// Default: always yes. Providers that own only a subset (e.g.
    /// FHIR-only, workspace-scoped) override this to signal skip.
    /// Used by [`AuthorizationRegistry`] for first-match dispatch.
    fn matches(&self, _req: &AuthorizationRequest) -> bool {
        true
    }

    /// Reach a decision for the given request.
    async fn check(
        &self,
        request: &AuthorizationRequest,
    ) -> Result<AuthorizationDecision, AuthorizationError>;
}

/// Reference provider that always allows. Testing / development only —
/// **never deploy this in production.**
#[derive(Debug, Default, Clone, Copy)]
pub struct AllowAllProvider;

#[async_trait]
impl AuthorizationProvider for AllowAllProvider {
    async fn check(
        &self,
        _req: &AuthorizationRequest,
    ) -> Result<AuthorizationDecision, AuthorizationError> {
        Ok(AuthorizationDecision::allow())
    }
}

/// Reference provider that always denies. Testing / development /
/// bootstrapping only.
#[derive(Debug, Default, Clone, Copy)]
pub struct DenyAllProvider;

#[async_trait]
impl AuthorizationProvider for DenyAllProvider {
    async fn check(
        &self,
        _req: &AuthorizationRequest,
    ) -> Result<AuthorizationDecision, AuthorizationError> {
        Ok(AuthorizationDecision::deny())
    }
}

/// A dispatching registry.
///
/// Design §22: local + remote providers coexist. The registry walks
/// its providers in order and hands the request to the first whose
/// [`AuthorizationProvider::matches`] returns true. If none matches,
/// the registry returns [`Decision::Indeterminate`] with a reason —
/// again, per S6, NEVER collapses to Allow.
pub struct AuthorizationRegistry {
    providers: Vec<Box<dyn AuthorizationProvider>>,
}

impl AuthorizationRegistry {
    /// Construct a registry from an ordered list of providers.
    /// First-match wins.
    pub fn new(providers: Vec<Box<dyn AuthorizationProvider>>) -> Self {
        Self { providers }
    }

    /// Answer an authorization request.
    pub async fn check(
        &self,
        request: &AuthorizationRequest,
    ) -> Result<AuthorizationDecision, AuthorizationError> {
        for provider in &self.providers {
            if provider.matches(request) {
                return provider.check(request).await;
            }
        }
        Ok(AuthorizationDecision::indeterminate(
            "no provider matched request",
        ))
    }
}
