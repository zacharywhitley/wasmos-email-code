//! FC-0029 resolver contract (Phase 0 MVP).
//!
//! Normative references:
//!
//! * FC-0029 §3.4 — resolvers are peers, not a special-case for
//!   human review.
//! * FC-0029 §35 — [`Resolver`] trait shape.
//! * FC-0029 §36 — [`RetryPolicy`] alternatives.
//! * FC-0029 §37 — [`ResolutionStatus`] surface.
//! * FC-0029 §68 — resolver kinds (Time, Human, Credential,
//!   External, Deterministic).
//!
//! # What this crate provides
//!
//! * [`Resolver`] — the trait every resolver implements. Sync in
//!   MVP; Phase 2 will layer an async surface on top for WASI 0.3.
//! * [`RetryPolicy`] — how the manager retries a resolver after a
//!   transient failure. `Signal`-driven, `Backoff(Duration)`, or
//!   `Never`.
//! * [`ResolutionStatus`] — the resolver's report to the manager on
//!   how a resolution attempt turned out.
//! * [`ResolverRegistry`] — dispatch keyed by `resolver_kind`. The
//!   manager owns one and hands resolvers a
//!   [`fc_authz_request::Requirement`] whenever a matching
//!   requirement appears.
//!
//! # What this crate deliberately DOES NOT provide
//!
//! * Any concrete resolver implementation — those live in sibling
//!   crates (`fc-resolver-test`, `fc-resolver-time`,
//!   `fc-resolver-human`, ...). Keeps the dep graph shallow.
//! * Any manager orchestration — see `fc-authz-manager`.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use fc_authz_request::{Requirement, RequirementId, RequestId, SatisfiedValue};

/// The resolver-side view of a satisfaction attempt.
///
/// FC-0029 §37 — resolvers report Success / Pending / Failed, and
/// the manager routes based on the returned status. Pending is
/// used when the resolver has kicked off async work (a human
/// challenge is issued, an external call is enqueued, ...) but does
/// not yet have a value. The manager then waits for
/// [`Resolver::submit_fact`]-style callback from the resolver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ResolutionStatus {
    /// Resolver produced a value synchronously — the manager can
    /// stamp it into the requirement and continue.
    Success(SatisfiedValue),
    /// Resolver has started work; the manager should wait. The
    /// resolver eventually invokes
    /// [`fc_authz_manager::AuthorizationRequestManager::submit_fact`]
    /// out-of-band.
    Pending,
    /// Resolver failed. The manager applies [`RetryPolicy`] to
    /// decide whether to retry or fail the enclosing request.
    Failed {
        /// Diagnostic message. Kept opaque so a resolver can
        /// include arbitrary detail; sinks + audit log project
        /// this into structured events downstream.
        reason: String,
    },
}

/// FC-0029 §36 — how the manager retries a resolver after
/// [`ResolutionStatus::Failed`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum RetryPolicy {
    /// No retry — one shot. Used by test resolvers.
    Never,
    /// Retry when the resolver signals externally (e.g. via a
    /// completion hook the manager listens on). Used by human +
    /// external resolvers where retry cadence is caller-driven.
    Signal,
    /// Retry after `delay_seconds`. Used by time resolvers +
    /// credential resolvers whose backing services rate-limit.
    Backoff {
        /// Seconds to wait before the next attempt.
        delay_seconds: u64,
        /// Maximum retry count before the manager gives up and
        /// transitions to [`fc_authz_request::RequestState::Denied`].
        /// `None` = retry indefinitely.
        max_attempts: Option<u32>,
    },
}

/// FC-0029 §35 — resolver contract.
///
/// A resolver is stateless from the manager's perspective: it takes
/// a [`Requirement`] and returns a [`ResolutionStatus`]. Concrete
/// implementations may carry state internally (e.g. a
/// `DeterministicResolver` carries a pending-value map keyed by
/// `RequestId`) but the trait surface treats each call
/// independently.
///
/// Sync in MVP — Phase 2 will wrap this in an async facade that
/// bridges to WASI 0.3 futures without changing the underlying
/// contract.
pub trait Resolver: Send + Sync {
    /// The resolver-kind slug the registry uses to route
    /// requirements to this resolver. FC-0029 §35 requires this to
    /// match [`Requirement::resolver_kind`].
    fn kind(&self) -> &str;

    /// Retry policy for [`ResolutionStatus::Failed`] outcomes.
    fn retry_policy(&self) -> RetryPolicy;

    /// Attempt to satisfy `requirement`. The manager calls this on
    /// each requirement whose `resolver_kind` matches
    /// [`Resolver::kind`].
    ///
    /// `request_id` is passed so the resolver can key any internal
    /// state (deterministic responses in tests, pending human
    /// challenges in production) on both dimensions.
    fn resolve(
        &self,
        request_id: &RequestId,
        requirement: &Requirement,
    ) -> ResolutionStatus;
}

/// FC-0029 §35 — resolver dispatch table.
///
/// The manager owns one and looks up resolvers by
/// [`Requirement::resolver_kind`]. A registry with no entry for a
/// requested kind is a manager-side error surfaced via
/// [`RegistryError::UnknownKind`] — the manager treats this as a
/// definitive `Deny` (a policy that requests a resolver kind the
/// runtime cannot serve is a runtime-configuration bug, not a
/// waitable condition).
///
/// The `Arc`-behind-the-scenes lets resolvers be shared across
/// manager instances without lifetime gymnastics. `Send + Sync` is
/// enforced by the [`Resolver`] trait bound so a resolver can be
/// invoked from any thread the manager schedules on.
#[derive(Clone, Default)]
pub struct ResolverRegistry {
    inner: BTreeMap<String, Arc<dyn Resolver>>,
}

impl std::fmt::Debug for ResolverRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolverRegistry")
            .field("kinds", &self.inner.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl ResolverRegistry {
    /// Empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a resolver. Panics on a duplicate kind — a
    /// double-registered resolver is a manager wiring bug that
    /// should fail loudly rather than silently shadow.
    pub fn register(&mut self, resolver: Arc<dyn Resolver>) {
        let kind = resolver.kind().to_owned();
        assert!(
            !self.inner.contains_key(&kind),
            "duplicate resolver kind: {kind}"
        );
        self.inner.insert(kind, resolver);
    }

    /// Look up a resolver by kind.
    pub fn get(&self, kind: &str) -> Result<Arc<dyn Resolver>, RegistryError> {
        self.inner
            .get(kind)
            .cloned()
            .ok_or_else(|| RegistryError::UnknownKind(kind.to_owned()))
    }

    /// The registered kinds. Sorted (BTreeMap iteration) so a
    /// diagnostic dump is stable across runs.
    pub fn kinds(&self) -> impl Iterator<Item = &str> {
        self.inner.keys().map(|s| s.as_str())
    }
}

/// Errors the registry surfaces.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RegistryError {
    /// A requirement referenced a resolver kind not registered with
    /// this registry. See [`ResolverRegistry::get`] for the manager's
    /// handling.
    #[error("no resolver registered for kind: {0}")]
    UnknownKind(String),
}

/// Adapter that lifts a satisfied-value shape into the
/// [`Requirement::satisfied`] slot. Kept as a free function so the
/// manager can call it without knowing the requirement's identity
/// (`RequirementId` is only used for diagnostics).
///
/// Present for the Phase 1+ path where the manager applies a value
/// received via an external callback rather than a direct
/// [`Resolver::resolve`] return. MVP does not exercise this — kept
/// as documented affordance.
pub fn apply_satisfied_value(
    requirement_id: &RequirementId,
    value: SatisfiedValue,
    now: i64,
    resolver_kind: &str,
) -> (SatisfiedValue, fc_authz_request::Provenance) {
    let _ = requirement_id;
    (
        value,
        fc_authz_request::Provenance {
            resolver_kind: resolver_kind.to_owned(),
            authenticated_principal: None,
            at: now,
            response_id: None,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StubResolver;
    impl Resolver for StubResolver {
        fn kind(&self) -> &str {
            "stub"
        }
        fn retry_policy(&self) -> RetryPolicy {
            RetryPolicy::Never
        }
        fn resolve(&self, _: &RequestId, _: &Requirement) -> ResolutionStatus {
            ResolutionStatus::Pending
        }
    }

    #[test]
    fn registry_registers_and_resolves() {
        let mut reg = ResolverRegistry::new();
        reg.register(Arc::new(StubResolver));
        let got = reg.get("stub").expect("registered kind");
        assert_eq!(got.kind(), "stub");
    }

    #[test]
    fn registry_unknown_kind_surfaces_error() {
        let reg = ResolverRegistry::new();
        // `get` returns `Arc<dyn Resolver>` on the Ok side, which is
        // not `Debug`; use pattern-match rather than `unwrap_err`.
        // RegistryError has one variant, so the exhaustive match
        // handles the enum with no unreachable arm.
        match reg.get("missing") {
            Err(RegistryError::UnknownKind(kind)) => assert_eq!(kind, "missing"),
            Ok(_) => panic!("expected an error"),
        }
    }

    #[test]
    #[should_panic(expected = "duplicate resolver kind")]
    fn registry_double_register_panics() {
        let mut reg = ResolverRegistry::new();
        reg.register(Arc::new(StubResolver));
        reg.register(Arc::new(StubResolver));
    }
}
