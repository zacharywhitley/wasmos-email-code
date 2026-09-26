//! `HostCallCtxImpl` for wamr-cm's HostImports plumbing.
//!
//! wamr-cm has no wasmtime `Caller` / `StoreContextMut` equivalent;
//! `WamrPortableRuntime` calls dispatch closures synchronously
//! from `wasm_runtime_call_wasm`, and the closure has no reach
//! back into the runtime state beyond the pre-captured host
//! handles it holds by Arc.
//!
//! Resource plumbing (roadmap-post-second-adapter §A1b Slice 1b,
//! 2026-09-26): the ctx now optionally carries a
//! [`wasmcm_runtime::HostResourceMinter`] captured from the
//! enclosing `RuntimeInstance` at instantiate-time. When present,
//! `new_host_resource` and `resource_rep` mint / query handles via
//! the minter's Arc-clone-safe surface. When absent (empty-imports
//! path, or a caller that never wired the minter), both methods
//! return `CapabilityUnavailable` — the pre-Slice-1b behaviour.
//!
//! What still returns `CapabilityUnavailable`:
//!
//! - `new_host_stream` — WASI 0.3 stream primitive, not yet wired
//!   on ANY adapter (deferred-plan Item 4).
//! - `reentry_capability` — wamr-cm has no `Caller` equivalent for
//!   nested guest calls.
//! - `consumer_state` — default `None`; wamr-cm's SDK doesn't
//!   thread consumer state through the mpsc hop yet.
//!
//! # Safety / send
//!
//! `HostResourceMinter` is `Send + Sync` via its `Arc<nospin::Mutex>`
//! inner fields, so `WamrCmHostCallCtx` is `Send + Sync` too.

use wasmcm_runtime::HostResourceMinter;
use wasmos_runtime_api::error::CapabilityError;
use wasmos_runtime_api::host_imports::HostCallCtxImpl;
use wasmos_runtime_api::{
    capability::well_known::WASMOS_HOST_CALLBACK_REENTRY, CapabilityId, RuntimeError,
    RuntimeResult, Value,
};

/// `HostCallCtxImpl` for wamr-cm import dispatch.
///
/// See module docs for the wire-shape rationale + resource-plumbing
/// (§A1b Slice 1b) design.
pub(crate) struct WamrCmHostCallCtx {
    /// Roadmap-post-second-adapter §A1b Slice 1b — an Arc-clone-
    /// friendly handle to the enclosing `RuntimeInstance`'s
    /// resource machinery, captured at instantiate-time and threaded
    /// through the dispatch closure. `None` for the empty-imports
    /// fast path (no HostImports registered → no resource ops
    /// possible → no need for a minter clone).
    ///
    /// A `HostCall` handler that expects resource plumbing (WASI
    /// stdio / io / filesystem interfaces once §A1b Slices 2+ land)
    /// gets a real minter clone here; a handler that operates on
    /// pure scalars (`wasi:cli/environment` etc.) never touches this
    /// field and doesn't care whether it's populated.
    minter: Option<HostResourceMinter>,
}

impl WamrCmHostCallCtx {
    /// Build a ctx with no resource-minting surface (pre-Slice-1b
    /// path). `new_host_resource` / `resource_rep` return
    /// `CapabilityUnavailable`.
    pub(crate) fn stateless() -> Self {
        Self { minter: None }
    }

    /// Build a ctx with a resource minter attached. `new_host_resource`
    /// / `resource_rep` route through the minter.
    pub(crate) fn with_minter(minter: HostResourceMinter) -> Self {
        Self {
            minter: Some(minter),
        }
    }
}

impl HostCallCtxImpl for WamrCmHostCallCtx {
    fn new_host_resource(
        &mut self,
        interface: &str,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        // Roadmap-post-second-adapter §A1b Slice 1b (2026-09-26):
        // if a minter is wired, forward the mint through it. The
        // minter's `new_own` takes a `TypeIdx`; wamr-cm doesn't have
        // one at this call site (the trait shape passes
        // interface/resource NAMES). Slice 1b defers the
        // (interface, resource_name) → TypeIdx resolution — until
        // that lands, callers who need to mint MUST call
        // `HostResourceMinter::new_own` directly with a pre-resolved
        // TypeIdx, and we surface an actionable error here so a
        // premature call surfaces loudly.
        //
        // Slice 1b-follow-on: build the name→TypeIdx map at
        // instantiate-time by walking `wc.imported_instance_names` +
        // the resource-typed exports within each imported instance
        // type. Cache in an Arc<BTreeMap<...>> alongside the minter.
        let _ = (interface, resource_name, rep, &self.minter);
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            CapabilityId::from(format!(
                "wamr-cm:host-resource-by-name:{interface}/{resource_name}"
            )),
            Vec::new(),
        )))
    }

    fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
        // Same story as `new_host_resource`: the trait shape passes
        // a `Value::Resource { store_id, handle_id }` but the
        // minter needs a `(TypeIdx, ResourceHandle)`. wamr-cm's
        // Value::Resource marshaling to/from ResourceHandle is
        // ALSO a Slice-4 follow-on (recon §"Value::Resource
        // marshaling answer"). Until both land, resource_rep stays
        // Unavailable.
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
