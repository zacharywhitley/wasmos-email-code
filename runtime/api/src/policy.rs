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

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

extern crate alloc;

use async_trait::async_trait;

use crate::error::{RuntimeError, RuntimeResult};
use crate::host_imports::{HostCall, HostCallContext};
use crate::value::Value;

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
        self.policy
            .authorize(&*ctx, &self.iface, method, &args)
            .map_err(|e| {
                RuntimeError::msg(alloc::format!(
                    "authorization denied for {}.{}: {}",
                    self.iface,
                    method,
                    e
                ))
            })?;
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
