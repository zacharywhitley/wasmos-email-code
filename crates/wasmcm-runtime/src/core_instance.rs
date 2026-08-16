//! Instantiation-side context + core-instance flavour split.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4
//! (post-landing polish pass, 2026-08-15). Mechanical move only — no
//! logic changes.
//!
//! Contains four cooperating types the bind-time and instantiate-time
//! paths thread together:
//!
//! - [`ParentInstantiationContext`] — Session-13 (path #1) context
//!   bundle passed from a parent component instantiation into a
//!   nested-component instantiation so the nested's
//!   `build_resource_id_index` can adopt the parent's `ResourceId`
//!   for resource types the parent supplied via `import-type-*` args.
//! - [`ComponentTypeResolver`] — [`TypeResolver`] shim that walks a
//!   [`Component`]'s type-idx space via [`resolve_type_def`] and
//!   unwraps to [`DefValType`]. Consumed by
//!   [`wasmcm_adapter_gen::generate_lift_adapter`].
//! - [`RuntimeCoreInstance`] — two-flavour runtime-side representation
//!   of a `component.core_instances[i]` slot: `Engine` (real
//!   [`HostEngine::instantiate`] result) vs `Inline`
//!   (`CoreInstance::InlineExports` bag).
//! - [`InlineCoreInstance`] — the bag-of-exports payload +
//!   diagnostic per-func origin trace.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;

use wasmcm_adapter_gen::TypeResolver;
use wasmcm_host_api::{FuncHandle, GlobalHandle, InstanceHandle, MemoryHandle, TableHandle};
use wasmcm_ir::{Component, DefValType, ResourceId, TypeDef, TypeIdx};

use crate::{resolve_type_def, RuntimeError, SharedResourceRegistry};

/// Session-13 (path #1): context bundle passed from a parent
/// component instantiation into a nested-component instantiation so
/// the nested's `build_resource_id_index` can adopt the parent's
/// `ResourceId` for resource types the parent supplied via
/// `import-type-*` args.
///
/// The wit-bindgen 0.60 shim-component pattern is the driving case:
/// the shim declares `(import "import-type-view-session" (type (sub
/// resource)))` and the outer satisfies it with the outer's own
/// `$view-session` type via `(with "import-type-view-session" (type
/// $view-session))`. Pre-fix the shim minted a synthetic
/// imported-scope `ResourceId::new(u32::MAX, N)` for this slot, so
/// the shim's `type_idx_to_id` disagreed with the outer's. Method
/// self-args (e.g. TypeIdx 172) lowered through the shim ended up
/// keyed on the synthetic id — while the guest's `resource.new`
/// (which routes to the outer's registry, since it's the outer's
/// core module) filled the outer's table under the real id. Host-
/// facing lifts found an empty table and returned raw handles.
///
/// With this context in hand, `build_resource_id_index` maps the
/// shim's imported-type slots to the outer's real `ResourceId`, and
/// `instantiate_with_ref_imports` shares the outer's
/// `SharedResourceRegistry` with the nested — so the shim's table
/// lookups hit the outer's populated tables directly.
pub(crate) struct ParentInstantiationContext<'a> {
    /// The outer's shared registry. The nested reuses this same
    /// `Arc` for its own `InstanceResources::registry` field so table
    /// state flows through both sides of the composition.
    pub(crate) resources: SharedResourceRegistry,
    /// Import-name -> outer TypeIdx, for the subset of the nested
    /// component's imports that were satisfied by
    /// [`RefImportSource::Type`] (a type-typed import). Populated
    /// only for those slots; other imports (Instance, HostCallback,
    /// Func) don't participate in resource-id propagation.
    pub(crate) type_import_bindings: BTreeMap<String, TypeIdx>,
    /// Snapshot of the outer's `type_idx_to_id` at instantiate time,
    /// so the nested can resolve `type_import_bindings[name]` to a
    /// `ResourceId` without acquiring the shared registry lock.
    /// Session-14 moved the map off the shared registry and made it
    /// immutable-after-build per instance, so an `Arc` clone (not a
    /// deep snapshot) is sufficient.
    pub(crate) outer_type_idx_to_id: Arc<BTreeMap<u32, ResourceId>>,
    /// Reference to the parent's parsed component so we can walk the
    /// nested's imports by ordinal back to their wire name (the key
    /// into `type_import_bindings`).
    pub(crate) nested_component_marker: core::marker::PhantomData<&'a ()>,
}

impl<'a> ParentInstantiationContext<'a> {
    /// Given a nested-component import ordinal `k` (the argument
    /// passed to `Origin::Import(k)` inside the nested's
    /// [`resolve_resource_slot`]), locate the outer's `ResourceId`
    /// that was supplied to satisfy that import, if any.
    pub(crate) fn resource_id_for_import(
        &self,
        nested_component: &Component,
        import_ordinal: u32,
    ) -> Option<ResourceId> {
        let imp = nested_component.imports.get(import_ordinal as usize)?;
        let name = imp.name.name.as_ref();
        let outer_ty = self.type_import_bindings.get(name)?;
        self.outer_type_idx_to_id.get(&outer_ty.0).copied()
    }
}

/// [`TypeResolver`] shim that walks a [`Component`]'s type-idx space
/// via [`resolve_type_def`] and unwraps to [`DefValType`]. Used at
/// bind time to feed [`wasmcm_adapter_gen::generate_lift_adapter`]
/// the `TypeIdx` payloads it needs to flatten aggregate params /
/// results.
///
/// Non-`Defined` typedef bodies (imports, aliases resolving to a func
/// type, ...) return `None`; the generator then errors with
/// [`GenError::UnresolvedTypeRef`] and the runtime falls back to the
/// interpreter for that export.
pub(crate) struct ComponentTypeResolver<'a>(pub(crate) &'a Component);

impl TypeResolver for ComponentTypeResolver<'_> {
    fn resolve(&self, idx: TypeIdx) -> Option<&DefValType> {
        match resolve_type_def(self.0, idx)? {
            TypeDef::Defined(dvt) => Some(dvt),
            _ => None,
        }
    }
}

/// Runtime-side representation of a `component.core_instances[i]`
/// slot. Two flavours:
///
/// - [`Self::Engine`] — the classic form: the runtime called
///   [`HostEngine::instantiate`] on an underlying core module and holds
///   the engine's [`InstanceHandle`]. Export lookups (`resolve_core_func`,
///   `resolve_core_mem`, ...) round-trip through the engine's
///   `instance_export_*` methods.
/// - [`Self::Inline`] — the "bag-of-exports" (`CoreInstance::InlineExports`)
///   form: no engine-side instance exists; the runtime pre-resolved
///   each inline export at instantiate time into a concrete handle and
///   stashed the (name → handle) map on [`InlineCoreInstance`]. Export
///   lookups hit the map directly.
pub(crate) enum RuntimeCoreInstance {
    Engine(InstanceHandle),
    Inline(InlineCoreInstance),
}

/// Bag-of-exports side of [`RuntimeCoreInstance`]. Each per-sort map
/// keys `String` (the export name) to a concrete engine-issued handle,
/// resolved once at instantiate time.
#[derive(Default)]
pub(crate) struct InlineCoreInstance {
    pub(crate) funcs: BTreeMap<String, FuncHandle>,
    pub(crate) mems: BTreeMap<String, MemoryHandle>,
    pub(crate) tables: BTreeMap<String, TableHandle>,
    pub(crate) globals: BTreeMap<String, GlobalHandle>,
    /// Diagnostic-only: for each func name in the bag, a short
    /// description of the `component.core_funcs[cfx].origin` that
    /// produced the handle (`Alias(#N)` or `Canon(#N)`).  Consulted
    /// only on the bag-of-exports type-mismatch failure path so the
    /// operator can trace WHICH canon-lower ordinal or WHICH alias
    /// emitted the wrong-shape entry.
    pub(crate) func_origins: BTreeMap<String, String>,
}

impl core::fmt::Debug for RuntimeCoreInstance {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Engine(h) => f.debug_tuple("Engine").field(h).finish(),
            Self::Inline(_) => f.write_str("Inline(<bag-of-exports>)"),
        }
    }
}
