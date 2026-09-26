//! Minimal [`HostCallCtxImpl`] for wamr-cm's HostImports plumbing.
//!
//! wamr-cm has no wasmtime `Caller` / `StoreContextMut` equivalent;
//! `WamrPortableRuntime` calls dispatch closures synchronously
//! from `wasm_runtime_call_wasm`, and the closure has no reach
//! back into the runtime state beyond the pre-captured host
//! handles it holds by Arc.
//!
//! For MVP that's fine — most `HostCall` implementations don't
//! need consumer state or fresh host resources at the wasmos-side
//! for a scalar-signature import call. The ctx returned here
//! implements:
//!
//! - `deadline() / cancelled() / task_id()` — return the defaults
//!   (`None` / `false` / `None`) per the engine-independence arc
//!   Slice 4 contract.
//! - `new_host_resource / resource_rep / new_host_stream` — return
//!   `CapabilityUnavailable`. Resource plumbing on the import side
//!   is a Slice-4 follow-on for wamr-cm (recon §"Value::Resource
//!   marshaling answer" defers Own/Borrow already; the host-side
//!   sibling defers here).
//! - `consumer_state / reentry_capability` — `None` (default). No
//!   worker-side consumer-state marshaling for MVP; file
//!   friction-ledger entry if a workload asks.
//!
//! # Safety / send
//!
//! Unit struct — trivially `Send`. The trampoline in `sdk.rs`
//! constructs one per dispatch call, borrows it exclusively for
//! the duration of the wrapped `HostCall::call(...)`, drops it
//! at return.

use wasmos_runtime_api::error::CapabilityError;
use wasmos_runtime_api::host_imports::HostCallCtxImpl;
use wasmos_runtime_api::{
    capability::well_known::WASMOS_HOST_CALLBACK_REENTRY, CapabilityId, RuntimeError,
    RuntimeResult, Value,
};

/// Minimal `HostCallCtxImpl` for wamr-cm import dispatch. See
/// module docs for the wire-shape rationale.
pub(crate) struct WamrCmHostCallCtx;

impl HostCallCtxImpl for WamrCmHostCallCtx {
    fn new_host_resource(
        &mut self,
        interface: &str,
        resource_name: &str,
        _rep: u32,
    ) -> RuntimeResult<Value> {
        // Slice-4 follow-on: resource plumbing on the import side.
        // Surface as CapabilityUnavailable so a workload that
        // reaches for fresh host resources during an import call
        // sees the miss loudly rather than a silent no-op.
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            CapabilityId::from(format!(
                "wamr-cm:host-resource:{interface}/{resource_name}"
            )),
            Vec::new(),
        )))
    }

    fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
        // Same follow-on. Returning a bogus u32 would risk
        // downstream lookups against a nonexistent host record;
        // fail loud instead.
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            CapabilityId::from("wamr-cm:host-resource:rep"),
            Vec::new(),
        )))
    }

    fn new_host_stream(
        &mut self,
        _interface: &str,
        _resource_name: &str,
        _producer: Box<
            dyn Iterator<Item = RuntimeResult<Value>> + Send + 'static,
        >,
    ) -> RuntimeResult<Value> {
        // Stream primitive is WASI 0.3 territory; wasmcm-runtime
        // M4 doesn't cover it either. CapabilityUnavailable is the
        // right shape.
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            CapabilityId::from("wasi:stream"),
            Vec::new(),
        )))
    }

    // consumer_state, reentry_capability, deadline, cancelled,
    // task_id all inherit the default `None`/`false` impls the
    // trait provides. See engine-independence arc Slice 4 for the
    // deadline / cancelled / task_id contract.
    fn reentry_capability<'a>(
        &'a mut self,
    ) -> Option<wasmos_runtime_api::host_imports::ReentryCapability<'a>>
    {
        // wamr-cm has no reentry primitive — a nested guest export
        // call from inside a host callback would require deep
        // wasmcm-runtime cooperation. Report as unavailable via
        // the default None path.
        let _ = WASMOS_HOST_CALLBACK_REENTRY; // grep-anchor
        None
    }
}
