//! WasmOS authorization decorator — generic pre-dispatch authority
//! check wrapping any [`HostCall`] registered on a
//! [`crate::HostImports`] registry.
//!
//! See `docs/design/runtime-abstraction/` discussion of the
//! Sapera/Mohabi integration arc for the design rationale: service
//! registration establishes routing, not permission. This module adds
//! orthogonal authority at the shared `HostCall::call` dispatch
//! point. Both native-driver invocations and normal wasmtime linker-
//! dispatched imports pass through the same decorated handler — the
//! policy cannot be bypassed by switching transport layers.

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

extern crate alloc;

use async_trait::async_trait;

use crate::error::{RuntimeError, RuntimeResult};
use crate::host_imports::{HostCall, HostCallContext};
use crate::value::Value;

/// Typed authorization-denial error. Carries the (iface, method)
/// pair the decorator refused + the policy's stable `reason`.
///
/// This is the dedicated error category the decorator surfaces when
/// a `CapabilityPolicy::authorize` returns `Err`. Consumers of
/// `RuntimeError` can match on `RuntimeError::Unauthorized` to
/// classify authorization denials WITHOUT text-prefix matching —
/// the native driver + any future consumer should prefer this
/// typed variant to the string-level inspection the earlier
/// implementation relied on.
#[derive(Debug, Clone, thiserror::Error)]
#[error("authorization denied for {iface}.{method}: {reason}")]
pub struct AuthorizationError {
    /// The WIT interface name the denial applies to.
    pub iface: String,
    /// The method within `iface` that was denied.
    pub method: String,
    /// Human-readable rationale from the policy. The decorator
    /// does not interpret this — policy authors may put a stable
    /// code (e.g. `"readonly-sql"`) OR a free-form explanation.
    pub reason: String,
}

impl AuthorizationError {
    /// Construct a denial from component parts.
    pub fn new(
        iface: impl Into<String>,
        method: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            iface: iface.into(),
            method: method.into(),
            reason: reason.into(),
        }
    }
}

/// Pre-dispatch authorization gate for a protected WIT interface.
///
/// `authorize` is invoked BEFORE every `HostCall::call` fires on the
/// wrapped handler. Returning `Err` denies the call with no
/// provider-side mutation.
///
/// Implementations should:
/// - inspect `method` to classify the operation,
/// - inspect `args` where the method alone is ambiguous (e.g. SQL
///   `execute` where the SELECT/INSERT distinction lives in the first
///   argument),
/// - consult `ctx` (identity, grants) for the caller's authority,
/// - NOT perform any side effects (the context is immutable at this
///   call site).
pub trait CapabilityPolicy: Send + Sync + 'static {
    /// Return `Ok(())` to allow, `Err(RuntimeError)` to deny.
    fn authorize(
        &self,
        ctx: &HostCallContext<'_>,
        iface: &str,
        method: &str,
        args: &[Value],
    ) -> RuntimeResult<()>;
}

/// Internal decorator — install via
/// [`crate::HostImports::protect`] or
/// [`crate::context::ExecutionContext::with_authority`].
pub(crate) struct AuthorizedHostCall {
    inner: Arc<dyn HostCall>,
    iface: String,
    policy: Arc<dyn CapabilityPolicy>,
}

impl AuthorizedHostCall {
    pub(crate) fn new(
        inner: Arc<dyn HostCall>,
        iface: impl Into<String>,
        policy: Arc<dyn CapabilityPolicy>,
    ) -> Self {
        Self {
            inner,
            iface: iface.into(),
            policy,
        }
    }
}

#[async_trait]
impl HostCall for AuthorizedHostCall {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // Immutable borrow — pre-dispatch side effects on `ctx` from
        // the policy are structurally impossible.
        if let Err(inner) = self.policy.authorize(&*ctx, &self.iface, method, &args) {
            // Wrap the policy's raw error into a typed
            // `AuthorizationError` so downstream consumers (the
            // wasm-cm native driver, in particular) can match on
            // the dedicated `RuntimeError::Unauthorized` variant
            // instead of inspecting an error message prefix.
            let auth = AuthorizationError::new(
                self.iface.clone(),
                method.to_string(),
                inner.to_string(),
            );
            return Err(RuntimeError::Unauthorized(auth));
        }
        self.inner.call(ctx, method, args).await
    }

    async fn on_resource_drop(
        &self,
        ctx: &mut HostCallContext<'_>,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<()> {
        // Drops are cleanup — a prior authorized call issued the
        // resource; dropping it must not re-check authority.
        self.inner.on_resource_drop(ctx, resource_name, rep).await
    }
}
