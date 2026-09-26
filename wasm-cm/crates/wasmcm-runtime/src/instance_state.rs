//! Per-instance resource-side context types.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes.
//!
//! Contains three cooperating types that thread the runtime's
//! per-instance state through synth functions, trampolines, and
//! marshalling walkers:
//!
//! - [`PendingPostReturn`] — export-side debt raised by lifts with
//!   a `(post-return P)` opt; cleared by the auto path in
//!   `RuntimeInstance::call_export` or the manual
//!   `consume_result_and_post_return` path.
//! - [`ImportedResourceDropObserver`] / [`ImportedDropObservers`] —
//!   nm3 (F2 landing) surface for the "guest dropped an imported
//!   resource" callback used by JS-driver observers wiring into a
//!   canon-resource-drop trampoline.
//! - [`InstanceResources`] — the per-`RuntimeInstance` bundle of
//!   shared resource registry + per-instance `TypeIdx` → `ResourceId`
//!   map + owner + wire-dialect classification set. Trampoline
//!   closures capture a clone; per-call marshalling paths borrow.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_canonical::ResourceHandle;
use wasmcm_host_api::{FuncHandle, Value};
use wasmcm_ir::{ResourceId, TypeIdx};

use crate::{nospin, RuntimeError, SharedResourceRegistry};

/// A pending post-return debt tracked on [`RuntimeInstance`].
///
/// Populated by [`RuntimeInstance::call_export_no_auto_post_return`]
/// when the just-invoked export declared a `post-return` opt. Cleared
/// by [`RuntimeInstance::consume_result_and_post_return`] (which
/// invokes the post-return with the stashed flat values) or by the
/// automatic path inside [`RuntimeInstance::call_export`].
///
/// Per `CanonicalABI.md` §Canonical Post-Return, the post-return func
/// receives the *same* flat core values the lift returned — for a
/// memory-mode return that's a single `i32` pointer, so the guest can
/// free the region it realloc'd for the caller.
#[derive(Debug, Clone)]
pub struct PendingPostReturn {
    /// Name of the export the debt was raised by.
    pub export_name: String,
    /// The `post-return` func handle to call to discharge the debt.
    pub post_return_func: FuncHandle,
    /// The flat result values from the lift, forwarded to the
    /// post-return call verbatim.
    pub flat_result_values: Vec<Value>,
}

/// nm3 (F2 landing): callback type for the "guest dropped an imported
/// resource" observer surface. Fires from
/// [`Runtime::synthesize_resource_drop_trampoline`] after a successful
/// [`CanonResourceRegistry::drop_own_by`] with the freed
/// [`ResourceHandle`] as its sole argument. Fire-and-forget — the
/// trampoline never awaits, inspects, or propagates the observer's
/// return; a panicking observer will still trap the guest call, but
/// a merely-throwing host callback the observer wraps is the caller's
/// responsibility to isolate.
///
/// Kept as `Arc<dyn Fn(..)>` (not `Box<dyn FnOnce(..)>`) so the
/// observer map can hand out clones under a very short lock and the
/// actual invocation happens outside the lock — see the fire site
/// for the two-phase pattern that keeps the shared-registry lock
/// contention story consistent with every other trampoline.
pub type ImportedResourceDropObserver = Arc<dyn Fn(ResourceHandle) + Send + Sync + 'static>;

/// nm3 (F2 landing): shared map of registered observers, keyed by the
/// stable [`ResourceId`] the runtime already speaks internally.
/// Populated via
/// [`RuntimeInstance::set_imported_resource_drop_observer`]; captured
/// by the drop trampoline via [`Arc::clone`] at synth time so
/// registrations racing with an in-flight drop still land before the
/// next drop fires. Kept behind [`nospin::Mutex`] to match the
/// `#![no_std]` synchronisation used elsewhere in this crate.
pub(crate) type ImportedDropObservers =
    Arc<nospin::Mutex<BTreeMap<ResourceId, ImportedResourceDropObserver>>>;

/// Per-instance resource-side context passed into synth functions,
/// trampolines, and marshalling walkers.
///
/// Bundles the (potentially parent-shared) [`SharedResourceRegistry`]
/// with this instance's own `TypeIdx` → [`ResourceId`] map. See
/// [`ParentInstantiationContext`] for the parent/nested sharing story:
///
/// - `registry` is `Arc::clone`d from the parent when a nested
///   composition shares tables (wit-bindgen 0.60 shim-component case),
///   so `resource.new` in either side writes to the same tables.
/// - `type_idx_to_id` is per-instance so shim / outer TypeIdx spaces
///   are structurally isolated. Pre Session-14 the map lived on the
///   shared registry and a nested's TypeIdx entry could silently
///   overwrite the outer's under the same key. That collision cannot
///   occur here — a lookup uses the caller's own map.
///
/// Cheap to clone (two `Arc::clone`s). Trampoline closures capture a
/// clone; per-call marshalling paths borrow `&InstanceResources`.
///
/// [`Debug`] is a hand-rolled impl (rather than a `derive`) because
/// the nm3-landing `imported_drop_observers` field holds
/// `dyn Fn(..)` closures that do not themselves implement Debug.
#[derive(Clone)]
pub(crate) struct InstanceResources {
    /// The shared registry — tables, error-contexts, futures,
    /// streams, waitable-sets, owner. See [`CanonResourceRegistry`]
    /// for the lock discipline.
    pub(crate) registry: SharedResourceRegistry,
    /// nm3 (F2 landing): host-registered per-resource observers fired
    /// from the canon-resource-drop trampoline when a successful drop
    /// reclaims a slot. Keyed by [`ResourceId`] so a caller with the
    /// stable id (typically minted for an *imported* resource type)
    /// can register a Rust closure to notify a JS driver / other
    /// host-side machinery — the "guest dropped an imported resource"
    /// callback the F2-era `dropDispatchers` seam in
    /// `@wasmos/runtime-guest-bridge` was scaffolded against but the
    /// runtime had no way to reach until this landing. See
    /// [`RuntimeInstance::set_imported_resource_drop_observer`] for
    /// the registration surface and
    /// [`Self::synthesize_resource_drop_trampoline`] for the fire
    /// site.
    ///
    /// `Arc<Mutex<..>>` because the observers map is captured by the
    /// synthesised drop trampoline (a `HostFuncCallback` closure) at
    /// instantiate time via [`Arc::clone`]. Registrations happen
    /// AFTER the trampoline is built (a caller wires observers up
    /// from a JS driver after `driver.instantiateWithImports`
    /// returns) — the shared map lets late registrations reach the
    /// already-live trampoline. Kept behind [`nospin::Mutex`] to
    /// match the rest of this crate's `#![no_std]` synchronisation
    /// story.
    pub(crate) imported_drop_observers: ImportedDropObservers,
    /// §16.9.1: this instance's own [`InstanceOwner`] — the ordinal
    /// minted by [`Runtime::mint_instance_owner`] at build time.
    /// Distinct from the shared registry's `owner` field, which
    /// tracks whichever instance FIRST populated the registry (the
    /// outer, under wac-plug composition).
    ///
    /// The canon-resource drop trampoline
    /// ([`Self::synthesize_resource_drop_trampoline`]) captures this
    /// owner and passes it as the drop's `caller` argument so a
    /// satisfier's guest-side `[resource-drop]T` on a resource it
    /// itself minted resolves against the correct owner even when
    /// the shared registry's own `owner` names the outer. Without
    /// this the wac-plug crossing hit
    /// [`ResourceError::WrongOwner`] on every guest-side drop of a
    /// self-minted resource — the M16.9.1 second-order trap once the
    /// handle-on-wire dialect switch closed the resource.rep gap.
    pub(crate) owner: wasmcm_resources::InstanceOwner,
    /// This instance's own `TypeIdx` → [`ResourceId`] map. Built once
    /// at [`Runtime::instantiate_with_ref_imports`] time by
    /// [`build_resource_id_index`], immutable thereafter. `Arc`-shared
    /// so closures can capture without cloning the map contents.
    pub(crate) type_idx_to_id: Arc<BTreeMap<u32, ResourceId>>,
    /// §16.9.1 (M16 wasi:nn wac-plug crossing fix): the set of
    /// [`ResourceId`]s whose defining component imports
    /// `[resource-rep]T` — i.e. the wit-bindgen 0.44+ "standard
    /// Canonical-ABI" dialect where the wire is the opaque handle-
    /// index the guest re-hands to `canon.resource.rep` to reach the
    /// rep pointer. The complement (types with `[resource-new]` but
    /// no `[resource-rep]`) is the wit-bindgen 0.36 "rep-on-wire"
    /// dialect wasi-p2-filesystem uses.
    ///
    /// Populated at instance build time by iterating `component.canon`
    /// for `Canon::ResourceRep(t)` entries and resolving each `t` to
    /// its `ResourceId` via the fresh `type_idx_to_id` map.
    ///
    /// Consumed by [`crate::marshal::ResourceCtx::wire_of`] /
    /// [`crate::marshal::ResourceCtx::wire_of_by_id`] and by
    /// [`Self::synthesize_resource_new_trampoline`] to pick the wire
    /// convention. Dialect 1 (rep-on-wire) is the a55c9e4 default;
    /// dialect 2 (handle-on-wire) is the wac-plug crossing case where
    /// a sibling nested component's `[resource-rep]T` closes the
    /// round-trip on the same wire the smoke consumer re-emits. Under
    /// dialect 1 with a wit-bindgen 0.44 consumer the consumer's
    /// `_resource_rep(handle=rep)` trampoline call unpacks the rep
    /// value as a handle-index and reads a nonexistent slot — that is
    /// the M16.9 trap ("resource slot 45872 out of bounds").
    pub(crate) types_with_rep_import: Arc<BTreeSet<ResourceId>>,
}

impl core::fmt::Debug for InstanceResources {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // `imported_drop_observers` reports its length rather than
        // its contents — a `dyn Fn` is not Debug.
        let observer_count = self
            .imported_drop_observers
            .try_lock()
            .map_or(0, |m| m.len());
        f.debug_struct("InstanceResources")
            .field("registry", &self.registry)
            .field("owner", &self.owner)
            .field("type_idx_to_id", &self.type_idx_to_id)
            .field("types_with_rep_import", &self.types_with_rep_import)
            .field("imported_drop_observers", &observer_count)
            .finish()
    }
}

impl InstanceResources {
    /// Resolve a component-level [`TypeIdx`] to the [`ResourceId`] of
    /// the resource type it names via this instance's own map.
    ///
    /// The failure surface preserves the pre-Session-14 shape:
    /// [`RuntimeError::UnknownResourceType`] with the offending
    /// `TypeIdx`, so tests and diagnostics continue to see the
    /// caller-facing type name rather than an internal id.
    pub(crate) fn resource_id(&self, type_idx: TypeIdx) -> Result<ResourceId, RuntimeError> {
        self.type_idx_to_id
            .get(&type_idx.0)
            .copied()
            .ok_or(RuntimeError::UnknownResourceType { type_idx })
    }

    /// Roadmap-post-second-adapter §A1b resource-plumbing arc Slice
    /// 1a: build an [`HostResourceMinter`] carrying Arc-clones of the
    /// shared registry + type_idx_to_id map. Used by
    /// [`crate::RuntimeInstance::host_resource_minter`] — see there
    /// for the shape rationale.
    pub(crate) fn to_minter(&self) -> HostResourceMinter {
        HostResourceMinter {
            registry: Arc::clone(&self.registry),
            type_idx_to_id: Arc::clone(&self.type_idx_to_id),
        }
    }

    /// §16.9.1: does the resource with this [`ResourceId`] use the
    /// wit-bindgen 0.44+ "handle-on-wire" dialect? See
    /// [`Self::types_with_rep_import`] for the two-dialect story.
    ///
    /// Returns `false` for imported resources (they're conduit-only
    /// and their dialect is determined by whichever component defines
    /// the type — this instance's `types_with_rep_import` only
    /// enumerates resources whose defining component IS this
    /// instance's component).
    pub(crate) fn is_handle_on_wire_dialect(&self, id: ResourceId) -> bool {
        self.types_with_rep_import.contains(&id)
    }
}

/// Roadmap-post-second-adapter §A1b resource-plumbing arc Slice 1a
/// (2026-09-26) — Arc-clone-friendly handle that lets an out-of-
/// crate host-callback ctx mint and query resource handles bound to
/// an enclosing [`crate::RuntimeInstance`], *without* holding a
/// `&mut RuntimeInstance`.
///
/// # Motivation
///
/// wamr-cm's `HostCallCtxImpl::new_host_resource` / `resource_rep`
/// implementation runs inside a `HostCallbackDispatch` closure — a
/// `Arc<dyn Fn(u32, &[ComponentValue]) -> Result<Vec<...>>, RuntimeError>`
/// with no reach back into `RuntimeInstance`. Wasmtime's equivalent
/// (`HostCallCtxAdapter` at `runtime/wasmtime/v48/src/host_imports.rs`)
/// reaches its store-side resource machinery through a live
/// `wasmtime::StoreContextMut<'a, T>` handed to every host-fn body.
/// wamrx offers no such handle; the dispatch closure is on its own.
///
/// This type is the wasmcm-runtime-side answer: a `Clone`-cheap
/// handle carrying `Arc`-clones of the shared registry + this
/// instance's per-instance `TypeIdx` → `ResourceId` map. wamr-cm
/// captures a clone at [`crate::RuntimeInstance::host_resource_minter`]
/// time and threads it through the dispatch closure. The closure
/// hands the minter to the ctx; the ctx calls
/// [`Self::new_own`] / [`Self::rep`] as its trait methods.
///
/// # Ownership + concurrency
///
/// Both fields are `Arc`s over shared / instance-scoped tables. The
/// clone is O(2 pointer bumps). Method bodies acquire the registry's
/// short-lived lock — the same discipline every canon-resource
/// trampoline uses. `Send + Sync` under `Arc<nospin::Mutex<...>>`.
///
/// # What's NOT here
///
/// - `(interface, resource_name) → TypeIdx` lookup. Consumers
///   pre-resolve the TypeIdx via the component IR walk (see
///   [`crate::RuntimeInstance::resource_type_idx`] once that lands)
///   before entering the closure. Keeps the minter's per-call cost
///   at "lookup TypeIdx in a small BTreeMap + acquire one lock" and
///   the IR walk (which happens once per interface, offline) out of
///   the hot path.
///
/// - Ownership-checked drop. Drop is a `&mut RuntimeInstance`
///   operation (fires dtor via `&mut impl HostEngine`) and doesn't
///   fit a Clone-friendly Arc-based facade. Consumers that need to
///   drop a host-minted resource go through
///   `RuntimeInstance::drop_resource` on the host side, not the
///   minter.
#[derive(Clone)]
pub struct HostResourceMinter {
    registry: SharedResourceRegistry,
    type_idx_to_id: Arc<BTreeMap<u32, ResourceId>>,
}

impl HostResourceMinter {
    /// Mint a fresh owning [`ResourceHandle`] for the resource type
    /// named by `type_idx`, carrying the caller-supplied `rep_value`.
    ///
    /// The handle's [`wasmcm_resources::InstanceOwner`] stamp comes
    /// from the underlying [`crate::table_types::ResourceTable`]'s
    /// own owner (set at table-creation time by the runtime), NOT
    /// from anything the minter carries — matches the crate-internal
    /// `InstanceResources::new_own` semantics verbatim.
    ///
    /// # Errors
    ///
    /// - [`RuntimeError::UnknownResourceType`] if `type_idx` doesn't
    ///   resolve to a `ResourceId` in this instance's TypeIdx map.
    /// - [`RuntimeError::UnknownResourceId`] if the resolved id has
    ///   no backing table (would indicate a runtime bug).
    /// - Any error [`wasmcm_resources::ResourceTable::new_own`]
    ///   surfaces (currently just table-slot exhaustion at u32::MAX
    ///   — practically unreachable).
    pub fn new_own(
        &self,
        type_idx: TypeIdx,
        rep_value: u64,
    ) -> Result<ResourceHandle, RuntimeError> {
        let id = self.resource_id(type_idx)?;
        let mut reg = self.registry.lock();
        reg.new_own(id, rep_value)
    }

    /// Look up the rep value the handle currently maps to in the
    /// resource table backing `type_idx`. Mirror of
    /// [`crate::RuntimeInstance::resource_rep`] but callable from
    /// an Arc-clone context.
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::new_own`]; stale / forged handles
    /// return [`RuntimeError::Resource`].
    pub fn rep(
        &self,
        type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        let id = self.resource_id(type_idx)?;
        let reg = self.registry.lock();
        reg.rep(id, handle)
    }

    /// Same lookup as [`InstanceResources::resource_id`] but on a
    /// clone-owned type_idx_to_id snapshot.
    fn resource_id(&self, type_idx: TypeIdx) -> Result<ResourceId, RuntimeError> {
        self.type_idx_to_id
            .get(&type_idx.0)
            .copied()
            .ok_or(RuntimeError::UnknownResourceType { type_idx })
    }
}

impl core::fmt::Debug for HostResourceMinter {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("HostResourceMinter")
            .field("type_idx_to_id_len", &self.type_idx_to_id.len())
            .finish()
    }
}
