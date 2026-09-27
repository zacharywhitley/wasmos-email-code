//! `HostCallCtxImpl` for wamr-cm's HostImports plumbing.
//!
//! wamr-cm has no wasmtime `Caller` / `StoreContextMut` equivalent;
//! `WamrPortableRuntime` calls dispatch closures synchronously
//! from `wasm_runtime_call_wasm`, and the closure has no reach
//! back into the runtime state beyond the pre-captured host
//! handles it holds by Arc.
//!
//! Resource plumbing (roadmap-post-second-adapter §A1b Slice 1b,
//! 2026-09-26 + Slice 1c, 2026-09-26): the ctx carries an
//! `Option<ResourceCtx>` bundle — a
//! [`wasmcm_runtime::HostResourceMinter`] clone plus a pre-built
//! `(interface_name, resource_name) → TypeIdx` map + a stable
//! `store_id`. Together they let `HostCallCtxImpl::new_host_resource`
//! + `resource_rep` route real ResourceHandles through the trait
//! surface's `Value::Resource { store_id, handle_id }` shape.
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
//! inner fields, the resource-type map is an `Arc<BTreeMap>`, and
//! `store_id` is a plain `u64` — so `WamrCmHostCallCtx` is `Send +
//! Sync` too.

use std::collections::BTreeMap;
use std::sync::Arc;

use wasmcm_ir::TypeIdx;
use wasmcm_runtime::HostResourceMinter;
use wasmos_runtime_api::error::CapabilityError;
use wasmos_runtime_api::host_imports::HostCallCtxImpl;
use wasmos_runtime_api::{
    capability::well_known::WASMOS_HOST_CALLBACK_REENTRY, CapabilityId, RuntimeError,
    RuntimeResult, Value,
};

/// Pre-built name → TypeIdx map produced from
/// `RuntimeInstance::imported_resource_types()` at instantiate-time.
/// Key is `(interface_name, resource_name)`. Immutable for the
/// instance's lifetime — Arc-shared so dispatch closures across
/// interfaces of the same instance capture the SAME map without
/// per-closure allocation.
pub(crate) type ResourceTypeIdxMap = Arc<BTreeMap<(String, String), TypeIdx>>;

/// Bundle of resource-plumbing state a wamr-cm HostCall ctx carries.
/// Kept as a separate struct so the outer ctx can be `Option<T>` for
/// the empty-imports fast path (no HostImports → no need to allocate
/// the map or clone the minter).
#[derive(Clone)]
pub(crate) struct ResourceCtx {
    /// Arc-clone-friendly handle to the enclosing `RuntimeInstance`'s
    /// resource machinery.
    pub minter: HostResourceMinter,
    /// Pre-built `(interface, resource) → TypeIdx` lookup. See
    /// [`ResourceTypeIdxMap`].
    pub type_idx_map: ResourceTypeIdxMap,
    /// Stable store id for this instance. Handed back to the guest
    /// inside every `Value::Resource { store_id, handle_id }` this
    /// ctx mints; used at decode time to sanity-check that a
    /// handle came from THIS store. Same u64 that
    /// [`wasmos_runtime_api::Value::Resource`]'s cross-store misuse
    /// check expects.
    pub store_id: u64,
}

/// `HostCallCtxImpl` for wamr-cm import dispatch.
///
/// See module docs for the wire-shape rationale + resource-plumbing
/// (§A1b Slice 1b + Slice 1c) design.
pub(crate) struct WamrCmHostCallCtx {
    /// Roadmap-post-second-adapter §A1b Slice 1b — an Arc-clone-
    /// friendly bundle of resource-plumbing state (minter +
    /// pre-built name → TypeIdx map + store_id). `None` for the
    /// empty-imports fast path (no HostImports registered → no
    /// resource ops possible → no need to clone the bundle).
    ///
    /// A `HostCall` handler that expects resource plumbing (WASI
    /// stdio / io / filesystem interfaces once §A1b Slices 2+ land)
    /// gets a real bundle here; a handler that operates on pure
    /// scalars (`wasi:cli/environment` etc.) never touches this
    /// field and doesn't care whether it's populated.
    resources: Option<ResourceCtx>,
}

impl WamrCmHostCallCtx {
    /// Build a ctx with no resource-plumbing surface (empty-imports
    /// fast path). `new_host_resource` / `resource_rep` return
    /// `CapabilityUnavailable`.
    pub(crate) fn stateless() -> Self {
        Self { resources: None }
    }

    /// Build a ctx with a resource-plumbing bundle attached.
    /// `new_host_resource` / `resource_rep` route through it.
    pub(crate) fn with_resources(resources: ResourceCtx) -> Self {
        Self {
            resources: Some(resources),
        }
    }
}

/// Encode a `(TypeIdx, ResourceHandle)` pair into a single `u64` for
/// the `handle_id` slot of `Value::Resource`. High 32 bits carry the
/// TypeIdx, low 32 bits carry the ResourceHandle. Symmetric with
/// [`decode_handle_id`].
///
/// Rationale: `Value::Resource` gives us `store_id: u64 + handle_id:
/// u64` — 16 bytes total. wasmtime v48 uses store_id for the adapter
/// disambiguator and handle_id for a fresh per-lift id it hashes
/// into an Arc-shared map. wamr-cm's design is different: the
/// `HostResourceMinter` already has the map, so handle_id just
/// needs to encode enough to look up (TypeIdx, ResourceHandle) →
/// rep. Bit-packing keeps the round trip pure — no per-instance
/// side table needed.
fn encode_handle_id(type_idx: TypeIdx, handle: wasmcm_canonical::ResourceHandle) -> u64 {
    (u64::from(type_idx.0) << 32) | u64::from(handle.0)
}

/// Inverse of [`encode_handle_id`]. Returns
/// `(TypeIdx, ResourceHandle)`.
fn decode_handle_id(handle_id: u64) -> (TypeIdx, wasmcm_canonical::ResourceHandle) {
    #[allow(clippy::cast_possible_truncation)]
    let type_idx = TypeIdx((handle_id >> 32) as u32);
    #[allow(clippy::cast_possible_truncation)]
    let handle = wasmcm_canonical::ResourceHandle((handle_id & 0xFFFF_FFFF) as u32);
    (type_idx, handle)
}

impl HostCallCtxImpl for WamrCmHostCallCtx {
    fn new_host_resource(
        &mut self,
        interface: &str,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        // Roadmap-post-second-adapter §A1b Slice 1c (2026-09-26):
        // route through the pre-built name → TypeIdx map + the
        // minter, then encode (TypeIdx, ResourceHandle) into the
        // Value::Resource handle_id slot. When the resource-plumbing
        // bundle isn't attached (empty-imports path), surface
        // CapabilityUnavailable — a handler that reaches for
        // resources on the empty-imports path is confused.
        let Some(rc) = self.resources.as_ref() else {
            return Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
                CapabilityId::from(format!(
                    "wamr-cm:host-resource:no-minter:{interface}/{resource_name}"
                )),
                Vec::new(),
            )));
        };
        // Version-agnostic lookup: the map is keyed on base
        // interface names (no `@x.y.z` suffix). A caller passing
        // `"wasi:io/streams@0.2.0"` and a guest that imports
        // `"wasi:io/streams@0.2.6"` both resolve to the same
        // TypeIdx via the shared base `"wasi:io/streams"`. Matches
        // the version-agnostic dispatch posture the auto-inject
        // path (`default_wasi_import_for`) already uses.
        let (base_iface, _version) = crate::wasi_native::split_wit_version(interface);
        let key = (base_iface.to_string(), resource_name.to_string());
        let Some(&type_idx) = rc.type_idx_map.get(&key) else {
            return Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
                CapabilityId::from(format!(
                    "wamr-cm:host-resource:unknown-name:{interface}/{resource_name}"
                )),
                Vec::new(),
            )));
        };
        let handle = rc
            .minter
            .new_own(type_idx, u64::from(rep))
            .map_err(|e| {
                RuntimeError::msg(format!(
                    "wamr-cm new_host_resource ({interface}/{resource_name}): \
                     minter.new_own failed: {e:?}"
                ))
            })?;
        Ok(Value::Resource {
            store_id: rc.store_id,
            handle_id: encode_handle_id(type_idx, handle),
        })
    }

    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        // Roadmap-post-second-adapter §A1b Slice 1c (2026-09-26):
        // decode the handle_id back to (TypeIdx, ResourceHandle),
        // check store_id matches THIS ctx, and query the rep via
        // the minter. Non-Resource values, cross-store handles, or
        // stale/forged handle bits all surface a clear error.
        let Value::Resource {
            store_id,
            handle_id,
        } = value
        else {
            return Err(RuntimeError::msg(format!(
                "wamr-cm resource_rep: expected Value::Resource, got {value:?}"
            )));
        };
        let Some(rc) = self.resources.as_ref() else {
            return Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
                CapabilityId::from("wamr-cm:host-resource:rep:no-minter"),
                Vec::new(),
            )));
        };
        if *store_id != rc.store_id {
            return Err(RuntimeError::msg(format!(
                "wamr-cm resource_rep: cross-store handle (got store_id={}, \
                 this ctx's store_id={}) — handle belongs to a different \
                 wamr-cm instance",
                store_id, rc.store_id,
            )));
        }
        let (type_idx, handle) = decode_handle_id(*handle_id);
        let rep_u64 = rc.minter.rep(type_idx, handle).map_err(|e| {
            RuntimeError::msg(format!(
                "wamr-cm resource_rep: minter.rep failed for \
                 (type_idx={type_idx:?}, handle={handle:?}): {e:?}"
            ))
        })?;
        u32::try_from(rep_u64).map_err(|_| {
            RuntimeError::msg(format!(
                "wamr-cm resource_rep: rep value {rep_u64} exceeds u32 — the \
                 minter stores u64 reps but the trait shape is u32; a caller \
                 that wants a u64 rep must call HostResourceMinter::rep \
                 directly"
            ))
        })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_id_encode_decode_roundtrip() {
        let cases = [
            (TypeIdx(0), 0u32),
            (TypeIdx(1), 42u32),
            (TypeIdx(0xDEAD), 0xBEEFu32),
            (TypeIdx(u32::MAX), u32::MAX),
        ];
        for (ty, h) in cases {
            let handle = wasmcm_canonical::ResourceHandle(h);
            let encoded = encode_handle_id(ty, handle);
            let (dty, dh) = decode_handle_id(encoded);
            assert_eq!(dty, ty, "TypeIdx round-trip failed for {ty:?}");
            assert_eq!(dh.0, h, "ResourceHandle round-trip failed for {h}");
        }
    }

    #[test]
    fn stateless_ctx_new_host_resource_returns_no_minter() {
        let mut ctx = WamrCmHostCallCtx::stateless();
        let err = ctx
            .new_host_resource("test:iface", "widget", 42)
            .expect_err("no-minter path must fail");
        let msg = err.to_string();
        assert!(msg.contains("no-minter"), "expected no-minter tag, got: {msg}");
    }

    #[test]
    fn stateless_ctx_resource_rep_returns_no_minter() {
        let mut ctx = WamrCmHostCallCtx::stateless();
        let value = Value::Resource {
            store_id: 1,
            handle_id: 0,
        };
        let err = ctx
            .resource_rep(&value)
            .expect_err("no-minter path must fail");
        let msg = err.to_string();
        assert!(msg.contains("no-minter"), "expected no-minter tag, got: {msg}");
    }

    #[test]
    fn resource_rep_rejects_non_resource_value() {
        let mut ctx = WamrCmHostCallCtx::stateless();
        let err = ctx
            .resource_rep(&Value::U32(42))
            .expect_err("non-Resource must fail");
        let msg = err.to_string();
        assert!(
            msg.contains("expected Value::Resource"),
            "message: {msg}"
        );
    }
}
