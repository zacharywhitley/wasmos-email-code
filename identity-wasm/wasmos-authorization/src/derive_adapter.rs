//! Adapter — WIT-derive → Rust-check (Slice E.a follow-on).
//!
//! Bridges the fortunecookie-shaped WIT boundary
//! `wasmos:authorization/provider@0.1.0/derive(principal, scope-hint)
//! → derived-capabilities` into the Rust
//! [`AuthorizationProvider::check(request) → decision`] shape.
//!
//! Design §18 defines the Rust boundary as `subject + action + resource
//! + context → decision`. Design §21 lists "capability" among the
//! provider variants — the WIT surface in this arc is capability-shaped
//! (returns a bundle of `capability` records). This adapter is the
//! narrow mapping from one to the other: given a request, ask the
//! deriver for the bundle, and answer Allow iff *some* non-expired
//! capability in the bundle matches the request's `resource.kind`
//! *and* the request's `action` name is one of its `rights`.
//!
//! ## Matching semantics (deliberately conservative)
//!
//! - **Resource:** exact-string match on `capability.resource ==
//!   request.resource.kind`. Design §19 keeps `kind` opaque —
//!   applications that need richer patterns (`fhir/*`, hierarchical
//!   URIs) apply their own matching in a wrapper provider.
//! - **Action:** exact-string match on `capability.rights.contains(
//!   request.action.as_str())`. Same reason.
//! - **Expiry:** capabilities with `expires_at.is_some_and(|t| t <=
//!   now)` are skipped; adapter uses `SystemTime::now()` unix seconds
//!   by default, and [`DeriveAdapter::with_now`] injects a clock for
//!   deterministic tests.
//! - **Constraints:** ignored in Slice E.a. Following slices tighten
//!   the adapter as concrete constraint semantics land upstream.
//! - **Provider error:** propagates as
//!   [`AuthorizationError`] — never collapses to `Allow` (design §29
//!   S6 invariant, mechanically covered by
//!   `tests/derive_adapter.rs::derive_provider_error_propagates_not_allow`).

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;

use crate::{
    AuthorizationDecision, AuthorizationError, AuthorizationProvider, AuthorizationRequest,
    Principal,
};

/// One capability, mirroring the WIT `capability` record verbatim so
/// data crosses the boundary without a semantic gap.
///
/// `resource` is a namespaced application-defined string (see WIT
/// doc comment; typical shapes are `"fhir/Patient"`,
/// `"dicom://hospital/study/123"`). `rights` is a set of
/// application-defined action tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capability {
    /// The namespaced resource this capability authorises against.
    pub resource: String,
    /// Rights (action names) the capability grants over the resource.
    pub rights: Vec<String>,
    /// Optional expiry (unix seconds). `None` = no enforced expiry.
    pub expires_at: Option<u64>,
    /// Free-form constraint attributes carried opaquely from the
    /// upstream deriver — the adapter does not interpret them in
    /// Slice E.a.
    pub constraints: Vec<(String, String)>,
}

/// The result of one `derive` call — a bundle of capabilities plus an
/// optional provenance handle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DerivedCapabilities {
    /// The zero-or-more capabilities derived for the subject.
    pub capabilities: Vec<Capability>,
    /// Opaque provenance identifier — passed through unchanged for
    /// audit correlation, not interpreted by this layer.
    pub provenance_id: Option<String>,
}

/// A "what can this principal do?" answer-shaped provider.
///
/// Design §21 recognises capability-shaped providers as one variant of
/// the authorization boundary. Implementers in the wasmos world are
/// typically host-side adapters over a WIT component that binds
/// `wasmos:authorization/provider@0.1.0/derive`. Tests use in-memory
/// static-fixture impls (see `tests/derive_adapter.rs`).
#[async_trait]
pub trait CapabilityDeriver: Send + Sync {
    /// Ask for the capability bundle for `subject`, optionally scoped
    /// by `scope_hint`. Providers MAY ignore the hint or use it to
    /// narrow the bundle they return.
    async fn derive(
        &self,
        subject: &Principal,
        scope_hint: Option<&str>,
    ) -> Result<DerivedCapabilities, AuthorizationError>;
}

type NowFn = Arc<dyn Fn() -> u64 + Send + Sync>;

/// Adapter that wraps a [`CapabilityDeriver`] and implements
/// [`AuthorizationProvider`].
///
/// See the module docs for the matching semantics.
pub struct DeriveAdapter<D: CapabilityDeriver> {
    inner: D,
    now_fn: NowFn,
}

fn system_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl<D: CapabilityDeriver> DeriveAdapter<D> {
    /// Wrap `inner` with the default wall-clock provider
    /// (`SystemTime::now()`, unix seconds).
    pub fn new(inner: D) -> Self {
        Self {
            inner,
            now_fn: Arc::new(system_now),
        }
    }

    /// Wrap `inner` with an injected clock closure — the adapter
    /// calls `now_fn()` to obtain unix seconds when evaluating
    /// capability expiry. For deterministic tests.
    pub fn with_now(
        inner: D,
        now_fn: impl Fn() -> u64 + Send + Sync + 'static,
    ) -> Self {
        Self {
            inner,
            now_fn: Arc::new(now_fn),
        }
    }
}

#[async_trait]
impl<D: CapabilityDeriver + 'static> AuthorizationProvider for DeriveAdapter<D> {
    async fn check(
        &self,
        request: &AuthorizationRequest,
    ) -> Result<AuthorizationDecision, AuthorizationError> {
        let bundle = self.inner.derive(&request.subject, None).await?;
        let now = (self.now_fn)();
        for cap in &bundle.capabilities {
            if cap.expires_at.is_some_and(|t| t <= now) {
                continue;
            }
            if cap.resource == request.resource.kind
                && cap.rights.iter().any(|r| r == request.action.as_str())
            {
                return Ok(AuthorizationDecision::allow());
            }
        }
        Ok(AuthorizationDecision::deny())
    }
}
