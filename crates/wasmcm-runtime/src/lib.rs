//! Top-level runtime orchestration.
//!
//! Drives a parsed [`wasmcm_ir::Component`] through a [`HostEngine`]
//! adapter: compiles every embedded core module, instantiates each
//! core-instance, resolves the exports that reach through a `canon
//! lift`, and exposes two call entry points:
//!
//! - [`RuntimeInstance::call_scalar_export`] — the M3 scalar-only
//!   path, kept as a thin shim over the general M4 entry point so
//!   existing callers see no behaviour change.
//! - [`RuntimeInstance::call_export`] — the M4 general path, accepting
//!   any [`ComponentValue`] and routing through the internal
//!   `marshal` module for aggregate / string / list marshalling.
//!
//! # Milestone 4 scope
//!
//! Component-Model value types: every scalar arm (bool, s8..u64, f32,
//! f64, char) plus `string`, `list<T>`, `record`, `tuple`, `flags`,
//! `enum`. Variant / option / result / resources / async are outside
//! M4 and surface as [`RuntimeError::Unsupported`] at first touch.
//!
//! # Canon opts (P0 #7 fix)
//!
//! Every canon lift's `(memory M)` / `(realloc R)` / `(post-return P)`
//! / `string-encoding` opts are resolved at bind time into a
//! `ResolvedCanonOpts` cache: the CM `CoreMemIdx` / `CoreFuncIdx`
//! are walked through the alias chain to real
//! [`wasmcm_host_api::MemoryHandle`] / [`wasmcm_host_api::FuncHandle`]s
//! against the just-instantiated core instances. The M3 code
//! silently discarded these opts; M4 honours them and rejects at bind
//! time when the shape is out-of-scope (async / callback /
//! always-task-return; or memory required but no realloc).
//!
//! # `no_std`
//!
//! Compiles under `#![no_std]` with `extern crate alloc`, matching the
//! surrounding wasmcm-* crates. Uses `alloc::collections::BTreeMap`
//! for the export index (no hashing) so no `std::collections`
//! dependency creeps in.

#![no_std]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicUsize, Ordering};

use wasmcm_adapter_gen::{generate_lift_adapter, GenError, TypeResolver};
use wasmcm_canonical::{
    flat_or_memory_params, flat_or_memory_results, ComponentValue, CoreValue, ParamMode,
    ResourceHandle, StringEncoding, MAX_FLAT_RESULTS,
};
use wasmcm_host_api::engine::HostFuncCallback;
use wasmcm_host_api::{
    ExternBinding, ExternImport, FuncHandle, GlobalHandle, HostEngine, ImportKey, InstanceHandle,
    MemoryHandle, ModuleHandle, TableHandle, Value,
};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ComponentInstance, CoreFuncIdx, CoreGlobalIdx,
    CoreInstance, CoreMemIdx, CoreTableIdx, DefValType, ExternType, FuncType, InstanceTypeDecl,
    Origin, PrimValType, ResourceId, ResourceType, SortIdx, SortTag, TypeBound, TypeDef, TypeIdx,
    ValType,
};
use wasmcm_resources::{InstanceOwner, ResourceError, ResourceTable};

mod marshal;
/// Wall 26: target-conditional `Mutex` shim that swaps `spin::Mutex`
/// for a `RefCell`-backed loud-on-re-entry variant on
/// `wasm32-unknown-unknown`. Public so `wasmcm-runtime-guest` can
/// import the same type on its own `Arc<Mutex<..>>` globals — the
/// two crates ship in the same guest wasm and both must use the
/// deadlock-free shim there. See `nospin.rs` for the codegen story.
pub mod nospin;
mod plan;
/// ADR-014 `ComponentRuntime` provider wiring — public so downstream
/// wrapper providers (e.g. `hosts/wasmtime-core`) can alias the opaque
/// handle types onto their own trait impls.
pub mod provider;
mod reentrancy;
// M12e-beta.1: corosensei-backed cooperative scheduler.  Feature-gated
// so `wasm32-unknown-unknown` runtime-guest builds (which have no
// native stack-switch primitive) don't try to pull the crate in. See
// `docs/m12e-scheduler-design.md` §3 Option A.
#[cfg(feature = "scheduler-fiber")]
pub mod scheduler;

#[cfg(feature = "scheduler-fiber")]
pub use scheduler::{sched, AsyncScheduler, SchedulerError, TaskId, TaskOutcome};

/// D-009 (elena-wasm) pre-empt call class. Re-exported so callers can
/// name it when driving [`Runtime::__reentrancy_test_enter`] or the
/// [`RuntimeInstance::preempt_export_names`] classifier from tests.
pub use reentrancy::PreemptClass;

/// Failure enum for the runtime.
///
/// Wraps host-engine and canonical-ABI errors so callers can pattern-
/// match on the root cause. [`RuntimeError::Unsupported`] is used for
/// every out-of-scope construct (variant/option/result, resources,
/// nested components, cross-module core imports, ...) so a caller can
/// tell "feature deferred to a later milestone" apart from a real
/// runtime failure.
#[derive(thiserror::Error, Debug)]
pub enum RuntimeError {
    /// The underlying host engine reported an error.
    #[error("engine: {0}")]
    Engine(#[from] wasmcm_host_api::Error),

    /// The canonical-ABI layer rejected a lift or lower.
    #[error("canonical: {0}")]
    Canonical(#[from] wasmcm_canonical::CanonError),

    /// The component uses a feature outside the current milestone.
    /// The payload is a short, human-readable description of the
    /// offending construct.
    #[error("unsupported feature at this milestone: {0}")]
    Unsupported(String),

    /// The requested export name was not present in the component's
    /// export list, or was present but not a func.
    #[error("export not found: {0}")]
    MissingExport(String),

    /// The named export exists but does not resolve to a `canon lift`
    /// so `call_scalar_export` has nothing to invoke.
    #[error("no callable canon lift for export {0}")]
    NotALift(String),

    /// An export's declared type does not agree with the type its
    /// canon lift produces. Surfaced at bind time from the P1 #11
    /// cross-check.
    #[error(
        "export type mismatch: declared type index {export_declared:?} disagrees with canon \
         lift target {canon_target:?}"
    )]
    TypeMismatch {
        /// The `TypeIdx` the export ascribed to the func, if any.
        export_declared: Option<TypeIdx>,
        /// The `TypeIdx` the canon lift produced.
        canon_target: TypeIdx,
    },

    /// A post-return debt-tracking rule was violated (M5).
    ///
    /// Emitted when:
    /// - a new export call would begin while the prior call's
    ///   post-return has not yet fired ("double post-return"), or
    /// - [`RuntimeInstance::consume_result_and_post_return`] is called
    ///   with no pending debt on record, or
    /// - a manual-mode caller tries to discharge a debt from a
    ///   different export than the one currently pending
    ///   (LIFO-only enforcement).
    #[error("post-return debt violation: {0}")]
    PostReturnDebtViolation(String),

    /// The export declared a memory-mode return type but its canon
    /// lift does not supply a `post-return` opt (M5 conformance).
    ///
    /// Surfaces only through the opt-in post-return conformance pass —
    /// standard `instantiate` remains lenient to preserve parity with
    /// wasmtime, which likewise does not enforce this at bind time.
    #[error(
        "export '{export_name}' declares a memory-mode return type but its canon lift does \
         not supply a (post-return) opt — the guest cannot reclaim the returned buffer"
    )]
    MissingPostReturn {
        /// The name of the offending export.
        export_name: String,
    },

    /// A [`wasmcm_resources`] operation failed — a stale, forged, or
    /// borrow-locked handle. Surfaced verbatim so the caller can pattern-
    /// match on the concrete arm (M6).
    #[error("resource: {0}")]
    Resource(#[from] ResourceError),

    /// A component-level type index that was expected to resolve to a
    /// `resource` type body did not. Surfaces at bind time when a canon
    /// `resource.new` / `.drop` / `.rep` names a typeidx whose IR entry
    /// is not a [`ResourceType::Defined`]. Also surfaces at call time
    /// if a canon lift takes an `own<T>` / `borrow<T>` whose target
    /// typeidx does not resolve to a known resource identity.
    #[error("type index {type_idx:?} does not name a component-defined resource type")]
    UnknownResourceType {
        /// The offending type index.
        type_idx: TypeIdx,
    },

    /// A resource-canon op resolved a [`TypeIdx`] to a [`ResourceId`]
    /// via the enclosing instance's map, but the shared registry has
    /// no table under that id. In practice this only fires if a
    /// caller reached the registry with an id its
    /// [`InstanceResources`] does not cover — e.g. handing a nested
    /// instance's [`ResourceId`] to the outer's registry without
    /// having wired the table through
    /// [`ParentInstantiationContext`]. Distinct from
    /// [`Self::UnknownResourceType`] because the `TypeIdx` resolved
    /// cleanly — the failure is table-side, not name-side.
    #[error("resource id {id:?} has no live table in the shared resource registry")]
    UnknownResourceId {
        /// The offending resource id.
        id: ResourceId,
    },

    /// A component-level import declared by the component was not
    /// supplied by the caller's [`Runtime::instantiate_with_imports`]
    /// map (M7). The default [`Runtime::instantiate`] entry point
    /// passes an empty map, so any component with imports lands here
    /// unless the caller opts into the imports-aware entry point.
    #[error("component-level import '{name}' was not satisfied by the caller")]
    UnsatisfiedImport {
        /// The wire name of the unsatisfied import.
        name: String,
    },

    /// The caller-supplied [`ImportedInstance`] for a func-typed
    /// import does not export a matching func under that name. Emitted
    /// at instantiate time so the mismatch cannot leak into a call.
    #[error(
        "import '{import_name}' asks for a func export on the supplied instance, but the \
         instance exposes no export named '{export_name}'"
    )]
    ImportedExportMissing {
        /// The wire name of the import being satisfied.
        import_name: String,
        /// The export name we looked up on the supplied instance
        /// (equals `import_name` in the default lookup shape).
        export_name: String,
    },

    /// A CM Canonical-ABI reentrancy rule was violated at the portable
    /// runtime layer — the generic backstop for cases where the
    /// specific rule detected is not one of the typed variants below.
    ///
    /// Landed for ADR-015 (D-2). The `String` payload names the rule
    /// and the offending code path in prose. See
    /// [`docs/decisions/ADR-015-reentrancy-invariants.md`](../../../docs/decisions/ADR-015-reentrancy-invariants.md).
    #[error("reentrancy: {0}")]
    Reentrancy(String),

    /// A specific R1 (`MAY_ENTER`) violation raised by the runtime's
    /// per-instance MAY_ENTER guard.
    ///
    /// Landed for ADR-015 INV-1 (Gap A / Gap C). Emitted when
    /// the runtime's internal `call_export_core` path observes that
    /// `instance` is already on the logical call stack — either the same
    /// instance
    /// (Gap A: `kind = SameInstance`) or an outer instance reached
    /// through a nested delegate composition (Gap C:
    /// `kind = CrossInstanceNesting`).
    ///
    /// The `from` field pinpoints which code path detected the
    /// re-entry attempt — useful for pinning tests to a specific
    /// enforcement point without instrumenting the runtime interior.
    #[error(
        "reentry into instance #{instance_id} rejected ({kind}) at {from}",
        instance_id = instance.as_u32(),
    )]
    ReentryIntoInstance {
        /// The [`InstanceOwner`] whose MAY_ENTER guard rejected the
        /// re-entry attempt.
        instance: InstanceOwner,
        /// Which flavour of R1 violation. See [`ReentrancyKind`].
        kind: ReentrancyKind,
        /// Which internal callsite caught the violation. Static string
        /// so it can be baked into the trap message without an
        /// allocation.
        from: &'static str,
    },

    /// The runtime tried to synthesise a code path that only functions
    /// against a `HostEngine` reporting
    /// [`wasmcm_host_api::EngineCapabilities::caller_mediated_call`] as
    /// `true`, but the underlying engine reports it as `false`.
    ///
    /// Landed for ADR-015 INV-3 (Gap E). Currently raised at bind-time
    /// by the host-callback trampoline mint on [`Runtime`] so an
    /// async-callback trampoline whose sync re-entry the backend cannot
    /// absorb refuses to bind, rather than surviving synthesis and
    /// trapping later when `opts.callback` actually fires.
    #[error(
        "operation '{operation}' requires a caller-mediated `HostEngine::call` \
         surface but the underlying engine reports `caller_mediated_call = false`"
    )]
    CallerMediatedCallRequired {
        /// A static string naming the runtime operation that needs the
        /// capability — kept concise for the trap message.
        operation: &'static str,
    },
}

/// Which flavour of MAY_ENTER violation [`RuntimeError::ReentryIntoInstance`]
/// carries. See [`docs/decisions/ADR-015-reentrancy-invariants.md`](../../../docs/decisions/ADR-015-reentrancy-invariants.md)
/// §D-1 / audit §6 for the rule catalogue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReentrancyKind {
    /// A `HostCallbackDispatch` closure attempted to re-enter the same
    /// [`RuntimeInstance`] it was fired from (audit Gap A). This is
    /// always R1-illegal, regardless of backend permissiveness.
    SameInstance,
    /// An outer instance's export delegated to a nested composition
    /// whose callback body tried to re-enter the outer instance
    /// (audit Gap C, M7-era). The re-entered instance is `.instance`;
    /// the currently-executing nested instance is *not* named — it is
    /// the innermost live frame on the runtime's call-stack set.
    CrossInstanceNesting,
    /// The self-hosted `runtime_state::with_state` singleton observed
    /// a re-entrant borrow attempt (audit Gap D). Currently surfaced
    /// as a panic on the wasm32 target (converted to `wasm_unreachable`
    /// by the codegen); this arm exists so a future host-side test
    /// harness can pattern-match on the classification without needing
    /// to intern a message string.
    SelfHosted,
}

impl core::fmt::Display for ReentrancyKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::SameInstance => "same-instance",
            Self::CrossInstanceNesting => "cross-instance-nesting",
            Self::SelfHosted => "self-hosted",
        })
    }
}

/// The portable runtime.
///
/// Owns a [`HostEngine`] adapter and hands it out to the callers of
/// `call_export` / `call_scalar_export` via [`Runtime::engine_mut`].
/// See the field docs for why the engine is stored inline (not behind
/// a `Box<dyn>`).
pub struct Runtime<E: HostEngine> {
    /// The engine adapter. Kept as a concrete type so the runtime can
    /// call into it without dynamic dispatch on the hot lift/lower
    /// path.
    engine: E,
    /// Monotonic counter minting a unique [`InstanceOwner`] per
    /// [`Self::instantiate_with_imports`] call. The ordinal is
    /// stashed on the resulting [`RuntimeInstance`] and stamped on
    /// every entry in that instance's [`ResourceTable`]s, so
    /// cross-instance access surfaces cleanly as
    /// [`ResourceError::WrongOwner`] via the ownership-checked
    /// entry points ([`RuntimeInstance::drop_resource`],
    /// [`RuntimeInstance::begin_borrow`]).
    ///
    /// Wraps at `u32::MAX`; realistic runtimes never approach that.
    next_instance_id: u32,
    /// §15.7 (option A): the runtime-scoped shared async-task table.
    /// Every [`RuntimeInstance`] this runtime produces (outer + nested)
    /// receives a clone of this Arc, so a task.return trampoline
    /// synthesized against the outer's instantiate flow and a
    /// dispatch-loop reader living on the nested instance see the same
    /// table. See [`SharedAsyncTaskTable`] for the rationale.
    async_task: SharedAsyncTaskTable,
    /// M10 R1: compile-once cache for generated canon-lift / canon-lower
    /// adapters. Every export whose shape the generator accepts
    /// (scalars + fixed-shape flat aggregates) is fed through
    /// [`wasmcm_adapter_gen::generate_lift_adapter`] or
    /// [`wasmcm_adapter_gen::generate_lower_adapter`] exactly once for
    /// the `(shape, direction, string-encoding)` tuple. Subsequent
    /// components / instances that expose the same shape reuse the
    /// cached [`ModuleHandle`] instead of paying the encode+compile cost
    /// again. See [`AdapterCacheKey`] for what the key normalises away —
    /// canon-opt func indices are folded so alias-chain differences do
    /// not split entries whose adapter body is bit-identical. Empty
    /// until the first canon-lift export is bound.
    adapter_cache: BTreeMap<AdapterCacheKey, AdapterCacheEntry>,
    /// M10 R3 (ADR-007): whether the precompiled marshal plan is
    /// engaged for eligible exports. Default `true`; benches flip it
    /// to `false` to isolate the plan's contribution to the wall-clock
    /// cost from the compiled-adapter wire's contribution.
    plan_enabled: bool,
    /// M10 R1: policy switch for the generated-adapter path. Default
    /// [`AdapterPolicy::AutoCompile`] — every eligible canon-lift
    /// shape is generated + compiled at instantiate time AND
    /// dispatched at call time through the target-import wire
    /// ([`wasmcm_host_api::ExternBinding::CoreFunc`]).
    /// [`AdapterPolicy::Disabled`] skips generation entirely — a
    /// no-cost bypass for callers that want the pre-M10 behaviour.
    adapter_policy: AdapterPolicy,
    /// ADR-015 INV-1 (Gap A + Gap C): the runtime-scoped MAY_ENTER
    /// guard. Shared with every [`RuntimeInstance`] this runtime
    /// produces so cross-instance nesting (outer X → nested Y →
    /// callback-into-X) is caught by a single set of currently-entered
    /// [`InstanceOwner`]s.  See
    /// [`crate::reentrancy`] for the enforcement contract.
    reentrancy: reentrancy::ReentrancyGuard,
    /// R3-Lower B1.2 + B1.3 (ADR-009 Phase 2): cumulative count of
    /// canon-lower trampoline invocations that took the precompiled
    /// [`plan::MarshalPlan`] fast path — `plan::lift_params_via_plan`
    /// + `plan::lower_result_via_plan` in place of the interpreter's
    /// [`marshal::lift_flat_component_value_memfree`] /
    /// [`marshal::lower_flat_component_value_memfree`] tree-walk.
    ///
    /// Bumped inside the closure body minted by
    /// [`Self::mint_host_callback_handle_with_local`] (B1.2, scalar /
    /// memfree-aggregate flat wire) AND
    /// [`Self::mint_host_callback_handle_memfull`] (B1.3, spill-only
    /// signatures whose leaves are still memfree — the plan drives the
    /// non-spilled side; the retptr side stays on `load_value_at_dyn`
    /// / `store_value_at_dyn`). A single call bumps `used` when the
    /// plan was buildable at mint time AND the trampoline body invoked
    /// at least one of the plan helpers.
    ///
    /// Held as `Arc<AtomicUsize>` because the trampoline closure is
    /// `'static + Send + Sync` — the counter outlives the mint call
    /// and multiple trampolines share the runtime-scoped view.
    ///
    /// Symmetric to [`Self::trampoline_plan_fallback_count`]; together
    /// they account for every `with_local` + `memfull` trampoline
    /// dispatch.
    trampoline_plan_used_count: Arc<AtomicUsize>,
    /// R3-Lower B1.2 + B1.3 (ADR-009 Phase 2): cumulative count of
    /// canon-lower trampoline invocations that fell through to the
    /// interpreter path — either because
    /// [`plan::MarshalPlan::try_build`] returned `None` (shape outside
    /// the R3 covered surface: memory-mode `string` / `list<T>` /
    /// `stream` / `future` leaf) at mint time, because
    /// [`Self::marshal_plan_enabled`] was false at mint time, or (in
    /// the memfull path) because both sides of the wire spilled to
    /// guest memory and neither plan helper could contribute.
    ///
    /// Symmetric to [`Self::trampoline_plan_used_count`]; see that
    /// field's docstring for the sharing / lifetime rationale and the
    /// per-call accounting rule.
    trampoline_plan_fallback_count: Arc<AtomicUsize>,
}

/// Look up the [`TypeDef`] at a component-level [`TypeIdx`].
///
/// The typeidx space is the union of type-section entries + imports +
/// aliases + component-level exports (which per the CM spec introduce
/// new type-space entries). `component.types` is the producer-keyed
/// vector — only entries with `Origin::Definition(k)` in
/// `types_by_idx` are reachable by direct indexing. Any typeidx
/// introduced by an alias or by a re-projecting export lives at a
/// position where `component.types.get(idx)` would return the wrong
/// value or `None`. Everything must go through `types_by_idx`.
pub(crate) fn resolve_type_def(component: &Component, ty: TypeIdx) -> Option<&TypeDef> {
    let resolved = component.types_by_idx.get(ty.0 as usize)?;
    match resolved.origin {
        Origin::Definition(k) => component.types.get(k as usize),
        // Alias / Import / Canon etc: not needed by the M4 aggregate
        // fixtures; returning None yields a clean Unsupported error
        // from the caller.
        _ => None,
    }
}

/// Reference-returning alias-chaser used by
/// [`crate::marshal::resolve_local_or_outer`]'s outer-fallback path.
///
/// [`resolve_type_def`] only follows `Origin::Definition` slots; any
/// value-position `Ref(TypeIdx(k))` whose `types_by_idx[k]` origin is
/// `Origin::Alias(_)` — the outer-component alias slots wit-bindgen
/// emits when a func's params or results transitively `use
/// pkg:iface.{some-type}` at component-level — fell through to a
/// "value type references type index N which is outside the outer
/// component's type space" diagnostic even when the alias chain
/// resolves to a perfectly-good `TypeDef::Defined` body.
///
/// This helper closes that gap for the borrow-returning `&TypeDef`
/// pathway by walking `Alias::Outer { sort: Type, count: 0, index }`
/// chains through `types_by_idx` until it reaches an
/// `Origin::Definition(k)` slot, then hands back `&component.types[k]`
/// — no clones, so `marshal::resolve_local_or_outer`'s existing
/// `Result<&'a TypeDef, _>` return type stays.
///
/// **Alias::InstanceExport is intentionally NOT handled here.** The
/// owned-return [`resolve_type_def_through_aliases`] does project
/// InstanceExport bodies out of imported-instance type-bodies, but
/// the projected body's inner `Ref(TypeIdx(_))` arms are scoped to
/// the SOURCE instance body's local type-space, not the outer
/// component's — handing such a body to the marshal walkers (which
/// resolve inner Refs against `types_by_idx`) produces cross-scope
/// mis-resolution (unbounded recursion when a local Ref happens to
/// numerically collide with an outer alias slot). Closing that
/// requires either (i) `Cow<'a, TypeDef>` + a recursive Ref-inliner
/// that rewrites the body's inner Refs against the source instance
/// body's local space, or (ii) threading a local-types override
/// down through every marshal walker so inner Refs resolve in the
/// correct scope — both are wider refactors than a single-rung
/// smoke-ladder step scopes. Endive's `TaskReturn { result:
/// Some(Ref(TypeIdx(N))) }` synthesis where TypeIdx(N)'s origin is
/// `Alias::InstanceExport { sort: Type }` is the concrete surface
/// waiting on that follow-up.
///
/// Depth-bounded at 16 hops for cycle safety, matching
/// [`resolve_type_def_through_aliases_inner`].
pub(crate) fn resolve_type_def_alias_ref(
    component: &Component,
    ty: TypeIdx,
) -> Option<&TypeDef> {
    resolve_type_def_alias_ref_inner(component, ty, 0)
}

fn resolve_type_def_alias_ref_inner(
    component: &Component,
    ty: TypeIdx,
    depth: u32,
) -> Option<&TypeDef> {
    if depth > 16 {
        return None;
    }
    let resolved = component.types_by_idx.get(ty.0 as usize)?;
    match resolved.origin {
        Origin::Definition(k) => component.types.get(k as usize),
        Origin::Alias(k) => {
            let alias = component.aliases.get(k as usize)?;
            match alias {
                Alias::Outer {
                    sort: wasmcm_ir::OuterSortTag::Type,
                    count: 0,
                    index,
                } => resolve_type_def_alias_ref_inner(
                    component,
                    TypeIdx(*index),
                    depth + 1,
                ),
                // Outer count>=1 and InstanceExport are intentionally
                // not walked here — see the doc-comment on
                // [`resolve_type_def_alias_ref`] for the cross-scope
                // Ref-rewriting follow-up.
                _ => None,
            }
        }
        // cargo-component 0.21 (wit-component 0.227) emits per-export
        // shim components that hoist every transitively-referenced
        // interface type through a chain of `(import "import-type-X"
        // (type (eq K)))` decls, then re-`(export "X" (type M))`s them
        // out. `absorb_export` inherits the target's origin verbatim,
        // so the re-exported slot lands with `Origin::Import(K)` — the
        // same origin the imported slot carries. Chase through the
        // import's `TypeBound::Eq(target)` to reach the underlying
        // `Definition` body in this same type-space; the shim's
        // instantiate-line `(with "import-type-X" (type OUTER_IDX))`
        // makes the substitution outer-scope-visible at wire time,
        // but for the memory-free walker (which resolves against the
        // shim component's own `types_by_idx`) the intra-component Eq
        // chain is what closes the loop. `SubResource` bounds stay
        // `None` — they are abstract, so the caller must route
        // through `resolve_resource_slot` for handle typing rather
        // than materialising a body here.
        Origin::Import(k) => {
            let imp = component.imports.get(k as usize)?;
            match imp.ty {
                ExternType::Type(wasmcm_ir::TypeBound::Eq(target)) => {
                    resolve_type_def_alias_ref_inner(component, target, depth + 1)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Alias-chasing companion to [`resolve_type_def`].
///
/// Where [`resolve_type_def`] bails on any origin other than
/// `Origin::Definition`, this walker follows outer aliases and
/// imported-instance projections so that a `TypeIdx` produced by
/// `(alias export $iface "T")` — or by an outer alias inside a nested
/// interface's instance-type body — resolves through to the ultimate
/// [`TypeDef`] body.
///
/// Cycle protection: the walker is bounded by a hard depth cap (16
/// hops). Real corpora don't chain aliases more than 3-4 deep; the
/// cap is defence in depth against a malformed component that
/// self-references. When it triggers we fall back to `None` so the
/// caller surfaces its own diagnostic.
///
/// Returns an owned [`TypeDef`] rather than a borrowed one because
/// the projection-through-instance-body path synthesises a value
/// (walking [`InstanceTypeDecl::Export`] with `Type(Eq(K))` yields the
/// pointed-at slot, which may itself be an alias hop away — the
/// result stitches back-references we can't safely lend a reference
/// into).
fn resolve_type_def_through_aliases(
    component: &Component,
    ty: TypeIdx,
) -> Option<TypeDef> {
    // ADR-0026 Wall 8 Layer 3 (2026-08-13): synthetic TypeIdx entries
    // (high-bit set — see [`wasmcm_ir::index::SYNTHETIC_TYPE_IDX_MARKER`])
    // live in the Component's
    // [`wasmcm_ir::Component::synthetic_type_store`] sidecar populated by
    // the alias-chase resolver below (via the Ref-rewriting inliner
    // [`project_instance_body_type_export_inlined`]). Dispatch there
    // first — synthetic ordinals never overlap the wire-parsed
    // `types_by_idx` space so the raw lookup below would silently miss
    // and callers would surface a spurious "outside the type space"
    // diagnostic. Mirrors the marshal-side dispatch at
    // [`crate::marshal::resolve_local_or_outer`].
    if ty.is_synthetic() {
        return component.resolve_synthetic(ty);
    }
    resolve_type_def_through_aliases_inner(component, ty, 0)
}

fn resolve_type_def_through_aliases_inner(
    component: &Component,
    ty: TypeIdx,
    depth: u32,
) -> Option<TypeDef> {
    if depth > 16 {
        return None;
    }
    let resolved = component.types_by_idx.get(ty.0 as usize)?;
    match resolved.origin {
        Origin::Definition(k) => component.types.get(k as usize).cloned(),
        Origin::Alias(k) => {
            let alias = component.aliases.get(k as usize)?;
            match alias {
                Alias::Outer {
                    sort: wasmcm_ir::OuterSortTag::Type,
                    // Wall-13: at the outer component's `types_by_idx`
                    // scope, the CM `count` field walks parent scopes.
                    // `count == 0` refers to the enclosing scope (this
                    // component's own type space); `count >= 1` walks
                    // out through nested-component boundaries which we
                    // haven't wired for cross-component alias chasing.
                    count: 0,
                    index,
                } => resolve_type_def_through_aliases_inner(
                    component,
                    TypeIdx(*index),
                    depth + 1,
                ),
                Alias::InstanceExport {
                    sort: SortTag::Type,
                    instance,
                    name,
                } => {
                    // ADR-0026 Wall 8 Layer 3 (2026-08-13): route through
                    // the Ref-rewriting projection helper FIRST so any
                    // inner `ValType::Ref(source_local_N)` in the returned
                    // body is rewritten to either an outer-scope Ref (when
                    // the source-local slot has an outer preimage), a
                    // `Prim` leaf (when the source-local slot is a bare
                    // primitive), or a synthetic Ref minted into
                    // [`wasmcm_ir::Component::synthetic_type_store`] (when
                    // the source-local slot is a `Defined` aggregate with
                    // no outer preimage). The un-inlined
                    // `project_instance_body_type_export` returns the raw
                    // source-instance-local body verbatim; its inner Refs'
                    // numerals silently collide with unrelated outer
                    // `types_by_idx` slots when downstream walkers
                    // (`type_needs_memory` / `flatten_vt`) chase them, and
                    // the walkers' cycle guard fires as a same-scope
                    // recursion inside a single aliased descent — the
                    // girder-actor `message` record pattern (record with
                    // nested record + list<u8> + list<tuple<string,string>>
                    // projected through an imported types instance) is the
                    // concrete surface this closes. See the tesseract
                    // marshal-side precedent (commit 7000309) for the
                    // pattern. The fallback below preserves pre-fix
                    // acceptance for shapes the inliner refuses (an inner
                    // Ref points at a resource-typed source-local slot
                    // without an outer preimage).
                    let mut visited: BTreeSet<(u32, wasmcm_ir::StringId)> = BTreeSet::new();
                    if let Some(td) = project_instance_body_type_export_inlined(
                        component, *instance, *name, &mut visited,
                    ) {
                        return Some(td);
                    }
                    let inst_entry = component.instances_by_idx.get(*instance as usize)?;
                    let import_ordinal = match inst_entry.origin {
                        Origin::Import(k) => k,
                        _ => return None,
                    };
                    let imp = component.imports.get(import_ordinal as usize)?;
                    let inst_ty_idx = match imp.ty {
                        ExternType::Instance(idx) => idx,
                        _ => return None,
                    };
                    let inst_body = match resolve_type_def(component, inst_ty_idx)? {
                        TypeDef::Instance(b) => b,
                        _ => return None,
                    };
                    project_instance_body_type_export(component, inst_body, *name, depth + 1)
                }
                _ => None,
            }
        }
        // Mirror the borrow-returning
        // [`resolve_type_def_alias_ref_inner`]'s `Origin::Import(k)`
        // chase — see its arm for the cargo-component 0.21 shim-export
        // pattern this closes. `TypeBound::Eq(target)` recurses on
        // `target`; `SubResource` stays `None`.
        Origin::Import(k) => {
            let imp = component.imports.get(k as usize)?;
            match imp.ty {
                ExternType::Type(wasmcm_ir::TypeBound::Eq(target)) => {
                    resolve_type_def_through_aliases_inner(component, target, depth + 1)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Walk an instance-type body's decls in wire order and project the
/// [`TypeDef`] named `wanted_name`. Handles the three type-export
/// flavours that surface at an instance boundary:
///
/// - `Export { ty: Type(SubResource) }`  → abstract resource. We can't
///   materialise a body — the resource identity is what matters, and
///   for that the caller should route through [`resolve_resource_slot`]
///   instead. Returns `None` here.
/// - `Export { ty: Type(Eq(local_k)) }`  → project the local-space
///   slot at `local_k`. That slot may itself be:
///     - an inline `Type(body)` decl (materialise directly),
///     - an `Alias::Outer { sort: Type, ... }` (chase into
///       `component.types_by_idx`),
///     - or an earlier `Export { Eq(...) }` chain (recurse).
/// - Any other export shape (Func / Value / Instance / CoreModule /
///   Component) → returns `None`; those aren't types in the CM
///   value-position sense.
fn project_instance_body_type_export(
    component: &Component,
    body: &wasmcm_ir::InstanceTypeBody,
    wanted_name: wasmcm_ir::StringId,
    depth: u32,
) -> Option<TypeDef> {
    if depth > 16 {
        return None;
    }
    // First, materialise the body's local type space so `Eq(K)`
    // projections can chase inline `Type` bodies and outer-alias
    // decls to their resolved targets — mirroring the walk in
    // [`resolve_interface_func_slot`].
    let mut local: alloc::vec::Vec<Option<TypeDef>> = alloc::vec::Vec::new();
    for decl in &body.decls {
        match decl {
            InstanceTypeDecl::Type(t) => local.push(Some((**t).clone())),
            InstanceTypeDecl::Alias(alias) => {
                let resolved = match alias {
                    Alias::Outer {
                        sort: wasmcm_ir::OuterSortTag::Type,
                        count: 1,
                        index,
                    } => resolve_type_def_through_aliases_inner(
                        component,
                        TypeIdx(*index),
                        depth + 1,
                    ),
                    Alias::Outer {
                        sort: wasmcm_ir::OuterSortTag::Type,
                        count: 0,
                        index,
                    } => local.get(*index as usize).and_then(Clone::clone),
                    _ => None,
                };
                local.push(resolved);
            }
            InstanceTypeDecl::Export {
                ty: wasmcm_ir::ComponentTypeExtern::Type(bound),
                ..
            } => match bound {
                wasmcm_ir::TypeBound::Eq(target) => {
                    local.push(local.get(target.0 as usize).and_then(Clone::clone));
                }
                wasmcm_ir::TypeBound::SubResource => local.push(None),
            },
            _ => {}
        }
    }
    for decl in &body.decls {
        if let InstanceTypeDecl::Export {
            name,
            ty: wasmcm_ir::ComponentTypeExtern::Type(bound),
        } = decl
        {
            if *name != wanted_name {
                continue;
            }
            return match bound {
                wasmcm_ir::TypeBound::Eq(target) => {
                    local.get(target.0 as usize).and_then(Clone::clone)
                }
                wasmcm_ir::TypeBound::SubResource => None,
            };
        }
    }
    None
}

/// Cross-scope Ref-inlining projection for
/// `Alias::InstanceExport { sort: Type, instance, name }`.
///
/// **Why this exists** — see the design note on
/// [`resolve_type_def_alias_ref`]. [`project_instance_body_type_export`]
/// (the un-inlined companion) hands back a `TypeDef` whose inner
/// `ValType::Ref(TypeIdx(N))` arms are scoped to the SOURCE instance's
/// local type space. Handing that body to the marshal walkers — which
/// resolve inner Refs against the OUTER component's `types_by_idx` — is
/// unsafe: a source-local index N will either miss (spurious
/// "out of range") or numerically collide with an unrelated outer slot
/// (unbounded recursion). The prior attempt reverted for exactly this
/// reason.
///
/// **What this does** — rewrites every inner Ref in the projected body
/// so it is safe to consume in the outer scope:
///
/// - If the source-local slot has a matching outer alias projection —
///   `component.types_by_idx[k].origin ==
///   Alias(InstanceExport { sort: Type, instance == source_instance,
///   name == source_export_name })` — substitute the source-local Ref
///   with `ValType::Ref(TypeIdx(k))`. The downstream walker will chase
///   THAT outer Ref via its own `resolve_local_or_outer` (recursively
///   through this helper if it too is an InstanceExport alias).
/// - Else if the source-local slot resolves to `Defined(Prim(p))`,
///   substitute with `ValType::Prim(p)`.
/// - Else refuse (return `None`) — the Ref points at a source-local
///   aggregate / resource without an outer projection and there is no
///   way to hand it to the outer walker without a fresh outer TypeIdx.
///
/// **Cycle safety.** `visited: &mut BTreeSet<(u32, StringId)>` records
/// every `(instance_ord, export_name)` pair currently on the projection
/// stack. Re-entering the same pair returns `None` rather than
/// recursing — protects against a component whose type body cross-
/// references itself through an alias-export chain (which blew the
/// guest wasm stack on the previous attempt).
///
/// # Approach choice
///
/// This is design-note approach **(A)** — `Cow<'a, TypeDef>` return
/// with a recursive Ref-inliner. Chosen over (B) — threading a
/// per-scope `local_types` override down through every marshal walker
/// — because (A) keeps every downstream signature unchanged; the
/// walkers still see a single `local_types: Option<&[Option<TypeDef>]>`
/// context and consume a `&TypeDef`. (B) would touch every walker fn
/// signature in `marshal.rs` and introduce a scope-stack lifetime the
/// borrow checker fights on the memory-mode path.
fn project_instance_body_type_export_inlined(
    component: &Component,
    instance_ord: u32,
    wanted_name: wasmcm_ir::StringId,
    visited: &mut BTreeSet<(u32, wasmcm_ir::StringId)>,
) -> Option<TypeDef> {
    if !visited.insert((instance_ord, wanted_name)) {
        // Cycle: this (instance, name) pair is already on the
        // projection stack. Bail rather than recurse.
        return None;
    }
    let result = project_instance_body_type_export_inlined_inner(
        component,
        instance_ord,
        wanted_name,
        visited,
    );
    visited.remove(&(instance_ord, wanted_name));
    result
}

fn project_instance_body_type_export_inlined_inner(
    component: &Component,
    instance_ord: u32,
    wanted_name: wasmcm_ir::StringId,
    visited: &mut BTreeSet<(u32, wasmcm_ir::StringId)>,
) -> Option<TypeDef> {
    // Resolve the instance's declared body via its top-level import.
    let inst_entry = component.instances_by_idx.get(instance_ord as usize)?;
    let import_ordinal = match inst_entry.origin {
        Origin::Import(k) => k,
        _ => return None,
    };
    let imp = component.imports.get(import_ordinal as usize)?;
    let inst_ty_idx = match imp.ty {
        ExternType::Instance(idx) => idx,
        _ => return None,
    };
    let inst_body = match resolve_type_def(component, inst_ty_idx)? {
        TypeDef::Instance(b) => b,
        _ => return None,
    };
    // Materialise the source instance's local type space AND, in
    // parallel, capture each slot's outer-scope preimage (where one
    // exists) so we can substitute a source-local `Ref(local_k)` with
    // an outer `Ref(outer_j)` when the walker later chases it. Every
    // slot picks up an outer preimage from one of three sources:
    //
    // 1. `Alias::Outer { count: 1, sort: Type, index: N }` decls — the
    //    source-local slot IS `outer.types_by_idx[N]`; substitute
    //    directly with `TypeIdx(N)`.
    // 2. `Export { name: X, ty: Type(_) }` decls — resolved after this
    //    walk by scanning outer `types_by_idx` for `Alias::InstanceExport
    //    { sort: Type, instance: instance_ord, name: X }` slots (that IS
    //    the outer projection of this named type export).
    // 3. `Type(_)` inline decls — no outer preimage; substitution only
    //    works when the inline body is a bare `Prim`.
    //
    // Mirrors the local-space walk in
    // [`project_instance_body_type_export`] and
    // [`resolve_interface_func_slot`].
    let mut source_local: alloc::vec::Vec<Option<TypeDef>> = alloc::vec::Vec::new();
    let mut source_local_export_names: alloc::vec::Vec<Option<wasmcm_ir::StringId>> =
        alloc::vec::Vec::new();
    let mut source_local_to_outer: alloc::vec::Vec<Option<TypeIdx>> = alloc::vec::Vec::new();
    for decl in &inst_body.decls {
        match decl {
            InstanceTypeDecl::Type(t) => {
                source_local.push(Some((**t).clone()));
                source_local_export_names.push(None);
                source_local_to_outer.push(None);
            }
            InstanceTypeDecl::Alias(alias) => {
                let (resolved, outer_pre) = match alias {
                    Alias::Outer {
                        sort: wasmcm_ir::OuterSortTag::Type,
                        count: 1,
                        index,
                    } => (
                        // Route through the scope-safe helper: if the
                        // outer TypeIdx traces through
                        // `Alias::InstanceExport { sort: Type, ... }`,
                        // its raw body carries source-instance-local
                        // Refs whose numerals silently collide with
                        // unrelated slots when stored into
                        // `source_local`. See the doc-comment on
                        // [`resolve_outer_type_for_local_scope`] for
                        // the DuckLink surface this closes.
                        resolve_outer_type_for_local_scope(
                            component,
                            TypeIdx(*index),
                            visited,
                        ),
                        Some(TypeIdx(*index)),
                    ),
                    Alias::Outer {
                        sort: wasmcm_ir::OuterSortTag::Type,
                        count: 0,
                        index,
                    } => (
                        source_local.get(*index as usize).and_then(Clone::clone),
                        source_local_to_outer.get(*index as usize).and_then(|o| *o),
                    ),
                    _ => (None, None),
                };
                source_local.push(resolved);
                source_local_export_names.push(None);
                source_local_to_outer.push(outer_pre);
            }
            InstanceTypeDecl::Export {
                name,
                ty: wasmcm_ir::ComponentTypeExtern::Type(bound),
            } => {
                match bound {
                    wasmcm_ir::TypeBound::Eq(target) => {
                        let td = source_local.get(target.0 as usize).and_then(Clone::clone);
                        source_local.push(td);
                        // The Eq(K) export re-exports slot K under a new
                        // name. Inherit K's outer preimage if any — the
                        // named-export scan below will layer its own
                        // preimage on top when the outer component
                        // projects THIS export by name.
                        source_local_to_outer.push(
                            source_local_to_outer.get(target.0 as usize).and_then(|o| *o),
                        );
                    }
                    wasmcm_ir::TypeBound::SubResource => {
                        source_local.push(None);
                        source_local_to_outer.push(None);
                    }
                }
                source_local_export_names.push(Some(*name));
            }
            _ => {}
        }
    }
    // Layer named-export outer preimages on top: scan outer
    // `types_by_idx` for `Alias::InstanceExport { sort: Type, instance
    // == instance_ord, name == <slot's export name> }` and record the
    // outer TypeIdx. This picks up type exports that don't have an
    // Alias::Outer origin (i.e. the interface declared the type
    // directly, and the outer component aliased it out by name).
    for (outer_idx, r) in component.types_by_idx.iter().enumerate() {
        let Origin::Alias(k) = r.origin else { continue };
        let Some(alias) = component.aliases.get(k as usize) else {
            continue;
        };
        let a_name = match alias {
            Alias::InstanceExport {
                sort: SortTag::Type,
                instance,
                name,
            } if *instance == instance_ord => *name,
            _ => continue,
        };
        for (slot, maybe_name) in source_local_export_names.iter().enumerate() {
            if maybe_name == &Some(a_name) && source_local_to_outer[slot].is_none() {
                source_local_to_outer[slot] = Some(TypeIdx(outer_idx as u32));
            }
        }
    }
    // Find the wanted export's TypeDef body in the source instance.
    //
    // Re-export short-circuit: when the export is `Type(Eq(target))`
    // and the source-local slot for `target` has an outer preimage
    // (source_local_to_outer[target] = Some(outer_idx)), the export is
    // SEMANTICALLY IDENTICAL to that outer TypeIdx.  Return the outer
    // preimage's body directly — chased through the alias — rather
    // than the inlined-Refs copy the walk below would produce.
    //
    // Rationale: source_local's TypeDef bodies carry source-instance-
    // local Refs (`Ref(TypeIdx(k))` bound to the SOURCE instance's
    // local type space).  Copying them into the destination scope and
    // rewriting via `inline_source_local_refs_in_def_val` walks
    // each Ref through `source_local_to_outer[k]` — but for a body
    // whose target IS a re-export (the source_local slot itself was
    // built from a source-scope Alias/Eq to another slot), the
    // rewriter substitutes destination-scope Refs that, when
    // downstream `flatten_vt_local` re-projects them, produce
    // structurally-larger flat forms than the semantically-identical
    // outer preimage.
    //
    // Concrete case that surfaced this bug at the M12c-adjacent
    // Endive smoke rung (2026-07-29):
    // * TypeIdx(20) = `Alias::InstanceExport { instance: 1, name: "type" }`
    // * Instance 1's decl 0 = `Alias::Outer { count: 1, index: 1 }` →
    //   source_local[0] = resolve_through_aliases(TypeIdx(1)) =
    //   `Record { Ref(local 1 = Enum), String }` (from instance 0's
    //   projection).
    // * Instance 1's decl 1 = `Export { name: "type", ty: Type(Eq(0)) }` →
    //   source_local[1] = clone of local[0].
    // * source_local_to_outer[0] = Some(TypeIdx(1)) (from the Alias::Outer
    //   line), and [1] = clone.
    // * Without this short-circuit: return the Record body, walker
    //   flattens field `Ref(local 1 = Enum)` = 1 slot but the Ref
    //   substitution rewrites to outer TypeIdx(1), whose downstream
    //   flatten re-projects the same Record → 3 slot flat. Field sum
    //   = 3 + 2 = 5 slots.
    // * With this short-circuit: chase outer TypeIdx(1) directly →
    //   flatten sees the outer body ONCE, produces 3 slot flat.
    // Both TypeIdx(1) and TypeIdx(20) now flatten to 3 slots, and
    // the enclosing Result{ok=4-slot Record, err=3-slot Record} flat
    // = 1 + max(4, 3) = 5 slots — matches wit-bindgen's emit for
    // slot .4 in the wasi:http adapter-wasm-cm.
    let mut wanted_body: Option<TypeDef> = None;
    for decl in &inst_body.decls {
        if let InstanceTypeDecl::Export {
            name,
            ty: wasmcm_ir::ComponentTypeExtern::Type(bound),
        } = decl
        {
            if *name != wanted_name {
                continue;
            }
            wanted_body = match bound {
                wasmcm_ir::TypeBound::Eq(target) => {
                    if let Some(Some(outer_preimage)) =
                        source_local_to_outer.get(target.0 as usize)
                    {
                        // Alias to an outer TypeIdx. First try the
                        // borrow-returning alias chase (Outer-count-0
                        // hops through outer Definition slots).  If
                        // that fails, the outer preimage is itself an
                        // InstanceExport projection — recurse via the
                        // full projection so the returned body chases
                        // all the way through nested re-exports to a
                        // scope-safe body.
                        if let Some(td) =
                            resolve_type_def_alias_ref(component, *outer_preimage)
                        {
                            return Some(td.clone());
                        }
                        if let Some(resolved) =
                            component.types_by_idx.get(outer_preimage.0 as usize)
                        {
                            if let Origin::Alias(k) = resolved.origin {
                                if let Some(Alias::InstanceExport {
                                    sort: SortTag::Type,
                                    instance: inner_instance,
                                    name: inner_name,
                                }) = component.aliases.get(k as usize)
                                {
                                    if let Some(td) =
                                        project_instance_body_type_export_inlined(
                                            component,
                                            *inner_instance,
                                            *inner_name,
                                            visited,
                                        )
                                    {
                                        return Some(td);
                                    }
                                }
                            }
                        }
                    }
                    source_local.get(target.0 as usize).and_then(Clone::clone)
                }
                wasmcm_ir::TypeBound::SubResource => None,
            };
            break;
        }
    }
    let wanted_body = wanted_body?;
    // Rewrite inner Refs. Only `TypeDef::Defined(_)` bodies need
    // rewriting — Func / Component / Instance / Resource are not in
    // value position from the perspective of the walkers that consult
    // this projection, and their inner refs would be Bug #other's
    // problem.
    match wanted_body {
        TypeDef::Defined(dvt) => {
            let inlined = inline_source_local_refs_in_def_val(
                component,
                &source_local,
                &source_local_to_outer,
                &dvt,
                visited,
            )?;
            Some(TypeDef::Defined(inlined))
        }
        other => Some(other),
    }
}

/// Recursive Ref rewriter for [`DefValType`].
///
/// Walks a `DefValType` and rewrites every inner `ValType::Ref` whose
/// index is source-instance-local. Returns `None` on any leaf we
/// cannot safely rewrite (aggregate / resource / func without an outer
/// projection) — the caller surfaces that as a diagnostic naming the
/// original alias.
fn inline_source_local_refs_in_def_val(
    component: &Component,
    source_local: &[Option<TypeDef>],
    source_local_to_outer: &[Option<TypeIdx>],
    dvt: &DefValType,
    visited: &mut BTreeSet<(u32, wasmcm_ir::StringId)>,
) -> Option<DefValType> {
    use alloc::boxed::Box;
    match dvt {
        DefValType::Prim(p) => Some(DefValType::Prim(*p)),
        DefValType::Record(fields) => {
            let mut out = alloc::vec::Vec::with_capacity(fields.len());
            for f in fields.iter() {
                let ty = inline_source_local_ref_in_val(
                    component,
                    source_local,
                    source_local_to_outer,
                    &f.ty,
                    visited,
                )?;
                out.push(wasmcm_ir::RecordField { name: f.name, ty });
            }
            Some(DefValType::Record(out.into_boxed_slice()))
        }
        DefValType::Variant(cases) => {
            let mut out = alloc::vec::Vec::with_capacity(cases.len());
            for c in cases.iter() {
                let ty = match &c.ty {
                    None => None,
                    Some(v) => Some(inline_source_local_ref_in_val(
                        component,
                        source_local,
                        source_local_to_outer,
                        v,
                        visited,
                    )?),
                };
                out.push(wasmcm_ir::VariantCase {
                    name: c.name,
                    ty,
                    refines: c.refines,
                });
            }
            Some(DefValType::Variant(out.into_boxed_slice()))
        }
        DefValType::List(inner) => {
            let inner = inline_source_local_ref_in_val(
                component,
                source_local,
                source_local_to_outer,
                inner,
                visited,
            )?;
            Some(DefValType::List(Box::new(inner)))
        }
        DefValType::Tuple(elements) => {
            let mut out = alloc::vec::Vec::with_capacity(elements.len());
            for e in elements.iter() {
                out.push(inline_source_local_ref_in_val(
                    component,
                    source_local,
                    source_local_to_outer,
                    e,
                    visited,
                )?);
            }
            Some(DefValType::Tuple(out.into_boxed_slice()))
        }
        DefValType::Flags(labels) => Some(DefValType::Flags(labels.clone())),
        DefValType::Enum(labels) => Some(DefValType::Enum(labels.clone())),
        DefValType::Option(inner) => {
            let inner = inline_source_local_ref_in_val(
                component,
                source_local,
                source_local_to_outer,
                inner,
                visited,
            )?;
            Some(DefValType::Option(Box::new(inner)))
        }
        DefValType::Result { ok, err } => {
            let ok = match ok {
                None => None,
                Some(v) => Some(Box::new(inline_source_local_ref_in_val(
                    component,
                    source_local,
                    source_local_to_outer,
                    v,
                    visited,
                )?)),
            };
            let err = match err {
                None => None,
                Some(v) => Some(Box::new(inline_source_local_ref_in_val(
                    component,
                    source_local,
                    source_local_to_outer,
                    v,
                    visited,
                )?)),
            };
            Some(DefValType::Result { ok, err })
        }
        // `own<T>` / `borrow<T>` carry a TypeIdx that resolves via
        // `resolve_resource_slot` — that resolver already handles the
        // aliased/imported InstanceExport shape correctly, so the outer
        // walker's resource-first probe in `flatten_vt` will succeed
        // even when the resource TypeIdx is source-local. Substitute
        // to the outer projection when we can find one (keeps
        // diagnostics stable); otherwise leave the TypeIdx as-is and
        // hope resolve_resource_slot lifts it. If neither works, the
        // walker surfaces `UnknownResourceType` cleanly.
        DefValType::Own(idx) => {
            let outer = source_local_to_outer
                .get(idx.0 as usize)
                .and_then(|s| *s)
                .unwrap_or(*idx);
            Some(DefValType::Own(outer))
        }
        DefValType::Borrow(idx) => {
            let outer = source_local_to_outer
                .get(idx.0 as usize)
                .and_then(|s| *s)
                .unwrap_or(*idx);
            Some(DefValType::Borrow(outer))
        }
        // Deferred value-type variants — surface as None so the
        // caller falls back to its existing Unsupported diagnostic
        // rather than silently mis-inlining.
        DefValType::Stream(_)
        | DefValType::Future(_)
        | DefValType::Map { .. }
        | DefValType::FixedLengthList { .. }
        | DefValType::ErrorContext => None,
    }
}

/// Resolve an outer-scope `TypeIdx` into a [`TypeDef`] whose inner
/// `Ref` arms are safe to consume when the body will be stored into a
/// downstream local scope (an interface's `local_types` for
/// [`resolve_interface_func_slot`], or the source instance's
/// `source_local` for
/// [`project_instance_body_type_export_inlined_inner`]).
///
/// **Why not just [`resolve_type_def_through_aliases`]?** — that walker
/// resolves `Alias::InstanceExport { sort: Type, ... }` by handing back
/// the source-instance's raw `TypeDef` body via
/// [`project_instance_body_type_export`]. The body's inner
/// `Ref(TypeIdx(N))` arms are source-instance-local — `N` counts into
/// the source instance's type space. When that body lands in the
/// destination scope's `local_types` slot, the marshal walker's
/// [`marshal::resolve_local_or_outer`] resolves inner Refs against the
/// destination `local_types` FIRST — and a source-local `N` numerically
/// colliding with an unrelated destination slot silently walks the
/// wrong body (produces the "spurious cycle" fingerprint that Wall
/// 13's cycle guard trips on).
///
/// This helper detects the `Alias::InstanceExport` case and routes
/// through [`project_instance_body_type_export_inlined`] instead —
/// that inliner rewrites every source-local Ref to an outer-scope Ref
/// (via the source-local → outer preimage map) or a `Prim` leaf. The
/// returned body is scope-safe for the destination.  Non-InstanceExport
/// chains fall back to [`resolve_type_def_through_aliases`] unchanged —
/// those are pure outer-scope chains whose inner Refs are already
/// outer-scope.
///
/// The `visited` set is threaded so the caller's projection stack
/// (when a `project_instance_body_type_export_inlined_inner` frame
/// invokes this helper) still guards against `(instance, name)`
/// re-entry across the inlining hop.
///
/// # Concrete surface (2026-08-10, DuckLink smoke)
///
/// `duckdb:extension/storage-host@4.0.0` imports the shared `types`
/// interface and re-projects its `duckvalue` type via
/// `Alias::Outer { count: 1, index: N }` inside the storage-host
/// interface body. Outer TypeIdx `N` is `Alias::InstanceExport
/// { sort: Type, instance: types_instance, name: "duckvalue" }`. The
/// `duckvalue` variant's `blob` case payload is `Ref(TypeIdx(10))`
/// meaning "types-instance-local slot 10 = `list<u8>`". Storage-host's
/// own local slot 10 is `scan-filter` (unrelated). Without this
/// helper the walker's `resolve_local_or_outer` chased `scan-filter`
/// via storage-host's local slot and Wall 13's cycle guard tripped
/// on the manufactured recursion. With this helper the inliner
/// substitutes source-local `Ref(10)` for the outer projection of
/// `list<u8>` BEFORE storage into `local_types` — the walker sees
/// an outer-scope Ref that resolves cleanly to `list<u8>`, and the
/// chain flattens.
fn resolve_outer_type_for_local_scope(
    component: &Component,
    outer_idx: TypeIdx,
    visited: &mut BTreeSet<(u32, wasmcm_ir::StringId)>,
) -> Option<TypeDef> {
    if let Some(resolved) = component.types_by_idx.get(outer_idx.0 as usize) {
        if let Origin::Alias(k) = resolved.origin {
            if let Some(Alias::InstanceExport {
                sort: SortTag::Type,
                instance,
                name,
            }) = component.aliases.get(k as usize)
            {
                if let Some(td) = project_instance_body_type_export_inlined(
                    component, *instance, *name, visited,
                ) {
                    return Some(td);
                }
                // Projection refused (an inner Ref had no outer
                // preimage / Prim leaf, or the projection walked into
                // a cycle its visited set caught). Fall through to
                // the raw alias-chase below — still returns the
                // pre-fix (potentially source-local-Ref) body, so the
                // caller's downstream diagnostic surface matches the
                // pre-fix shape rather than silently regressing.
            }
        }
    }
    resolve_type_def_through_aliases(component, outer_idx)
}

/// Recursive Ref rewriter for [`ValType`]. See
/// [`inline_source_local_refs_in_def_val`] for the substitution rules.
///
/// **Cycle detection across projections.** When the substituted outer
/// TypeIdx is itself an `Alias::InstanceExport { sort: Type }`, we
/// recursively invoke [`project_instance_body_type_export_inlined`]
/// with the SAME `visited` set. That descent doesn't consume the
/// result — its purpose is to prove the type graph reachable from this
/// point is acyclic (returns `Some(_)`) or to trip the cycle guard
/// (returns `None`, which we propagate as `None` from here). Without
/// this hop the walker would happily emit a body pointing at outer
/// Ref X whose projected body points at outer Ref Y whose projected
/// body points at outer Ref X — the walker re-enters
/// `resolve_local_or_outer` for each Ref with a fresh visited set,
/// and the loop only surfaces as a `call stack exhausted` guest-side
/// trap. That was the failure mode of the previous revert.
fn inline_source_local_ref_in_val(
    component: &Component,
    source_local: &[Option<TypeDef>],
    source_local_to_outer: &[Option<TypeIdx>],
    vt: &ValType,
    visited: &mut BTreeSet<(u32, wasmcm_ir::StringId)>,
) -> Option<ValType> {
    match vt {
        ValType::Prim(p) => Some(ValType::Prim(*p)),
        ValType::Ref(idx) => {
            // If the source-local slot has a matching outer projection,
            // substitute the source-local Ref with the outer Ref.
            if let Some(Some(outer)) = source_local_to_outer.get(idx.0 as usize) {
                // Cycle probe: if the outer TypeIdx is another
                // InstanceExport, recursively project through the same
                // visited set. Discard the projected body — this is
                // purely a graph-reachability check that surfaces
                // `None` when a cycle would loop the walker.
                if let Some(resolved) = component.types_by_idx.get(outer.0 as usize) {
                    if let Origin::Alias(k) = resolved.origin {
                        if let Some(Alias::InstanceExport {
                            sort: SortTag::Type,
                            instance,
                            name,
                        }) = component.aliases.get(k as usize)
                        {
                            project_instance_body_type_export_inlined(
                                component, *instance, *name, visited,
                            )?;
                        }
                    }
                }
                return Some(ValType::Ref(*outer));
            }
            // No outer projection. Fall back to inlining a Prim leaf
            // if the source-local body is a bare primitive.
            let slot = source_local.get(idx.0 as usize)?.as_ref()?;
            match slot {
                TypeDef::Defined(DefValType::Prim(p)) => Some(ValType::Prim(*p)),
                // wasmos ADR-0026 F.6 (2026-08-10): source-local Ref
                // to an aggregate `TypeDef::Defined` — mint a fresh
                // outer TypeIdx into the Component's synthetic type
                // store. The lifted body is the source-local Def with
                // its inner Refs recursively rewritten to outer /
                // Prim leaves — WITHOUT that recursive rewrite the
                // synthetic entry would still reference source-local
                // Refs the outer walker can't resolve.
                //
                // Refuse (return `None`, matching pre-fix behaviour)
                // when:
                // - No synthetic store is attached (caller didn't run
                //   attach_synthetic_type_store_if_missing yet), OR
                // - The inner rewrite couldn't complete for one of the
                //   sub-refs (e.g. a resource-typed field, an inner
                //   cross-scope projection that itself refused).
                //
                // The refusal falls through to the caller's existing
                // `Unsupported` diagnostic surface unchanged, so
                // pre-fix callers without a store see identical
                // behaviour.
                TypeDef::Defined(def) => {
                    let lifted = rewrite_def_val_source_local_to_outer(
                        component,
                        source_local,
                        source_local_to_outer,
                        def,
                        visited,
                    )?;
                    let synth_idx = component.mint_synthetic(TypeDef::Defined(lifted));
                    Some(ValType::Ref(synth_idx))
                }
                // Non-Defined slot — resource / func / component /
                // instance. Refuse; the caller drops back to the
                // existing Unsupported diagnostic.
                _ => None,
            }
        }
    }
}

/// wasmos ADR-0026 F.6 (2026-08-10) — walk a source-local
/// [`DefValType`] and rewrite every embedded source-local `Ref` to
/// its outer preimage (or inlined Prim leaf), producing a fully-
/// self-contained `DefValType` the caller can mint into a synthetic
/// outer TypeIdx.
///
/// Returns `None` (which the caller propagates as the pre-fix
/// refusal) when any inner Ref can't be resolved. That preserves the
/// pre-fix "we refused" shape rather than silently producing a
/// half-lifted body that would later trip a downstream resolver on
/// an unresolvable inner Ref.
///
/// Cycle detection: reuses the caller's `visited` set. If a Ref
/// resolves to an aggregate that then references itself (or the
/// original starting slot), the recursive call re-enters and the
/// projection walker's own cycle guard trips (returns `None` from
/// `inline_source_local_ref_in_val`).
fn rewrite_def_val_source_local_to_outer(
    component: &Component,
    source_local: &[Option<TypeDef>],
    source_local_to_outer: &[Option<TypeIdx>],
    def: &DefValType,
    visited: &mut BTreeSet<(u32, wasmcm_ir::StringId)>,
) -> Option<DefValType> {
    use alloc::boxed::Box;
    use wasmcm_ir::{RecordField, VariantCase};
    let rewrite = |vt: &ValType,
                   visited: &mut BTreeSet<(u32, wasmcm_ir::StringId)>|
     -> Option<ValType> {
        inline_source_local_ref_in_val(
            component,
            source_local,
            source_local_to_outer,
            vt,
            visited,
        )
    };
    match def {
        // Prim / bare cases pass through — no inner Refs to rewrite.
        DefValType::Prim(p) => Some(DefValType::Prim(*p)),
        DefValType::Enum(labels) => Some(DefValType::Enum(labels.clone())),
        DefValType::Flags(labels) => Some(DefValType::Flags(labels.clone())),

        // Homogeneous element types — walk the element.
        DefValType::List(inner) => {
            let inner_out = rewrite(inner, visited)?;
            Some(DefValType::List(Box::new(inner_out)))
        }
        DefValType::Option(inner) => {
            let inner_out = rewrite(inner, visited)?;
            Some(DefValType::Option(Box::new(inner_out)))
        }

        // Tuple / Record / Variant / Result — walk every field/case.
        DefValType::Tuple(types) => {
            let mut out = Vec::with_capacity(types.len());
            for t in types.iter() {
                out.push(rewrite(t, visited)?);
            }
            Some(DefValType::Tuple(out.into_boxed_slice()))
        }
        DefValType::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for f in fields.iter() {
                out.push(RecordField {
                    name: f.name,
                    ty: rewrite(&f.ty, visited)?,
                });
            }
            Some(DefValType::Record(out.into_boxed_slice()))
        }
        DefValType::Variant(cases) => {
            let mut out = Vec::with_capacity(cases.len());
            for c in cases.iter() {
                let ty_out = match &c.ty {
                    Some(t) => Some(rewrite(t, visited)?),
                    None => None,
                };
                out.push(VariantCase {
                    name: c.name,
                    ty: ty_out,
                    refines: c.refines,
                });
            }
            Some(DefValType::Variant(out.into_boxed_slice()))
        }
        DefValType::Result { ok, err } => {
            let ok_out = match ok {
                Some(t) => Some(rewrite(t, visited)?),
                None => None,
            };
            let err_out = match err {
                Some(t) => Some(rewrite(t, visited)?),
                None => None,
            };
            Some(DefValType::Result {
                ok: ok_out.map(Box::new),
                err: err_out.map(Box::new),
            })
        }

        // Own / Borrow / Stream / Future / ErrorContext — resource-
        // family arms. Refuse: rewriting resource identity across
        // scope boundaries needs the resource-table machinery
        // (Wall 12) that this helper doesn't wire. Falling back to
        // the pre-fix refusal is correct — the caller's Unsupported
        // diagnostic shape is preserved.
        _ => None,
    }
}

/// The three shapes a component-level type-idx can resolve to when the
/// resource machinery cares about "which resource identity does this
/// name?".
///
/// [`resolve_resource_slot`] returns one of these when a `TypeIdx` in
/// `component.types_by_idx` names a resource type — either a locally-
/// declared one (`Defined`) or an abstract host-imported one
/// (`Imported`). Any typeidx that does NOT ultimately name a resource
/// resolves to `None`.
///
/// Wall 12: pre-Wall-12 [`build_resource_id_index`] only registered
/// `Defined` resources through `Origin::Definition` slots — every
/// aliased projection of an imported resource (e.g. wit-bindgen's
/// `alias export instance <name>` into an outer `resource.drop T`)
/// looked "unknown" to the registry and tripped
/// [`RuntimeError::UnknownResourceType`] at instantiate time. The
/// adapter-wasm-cm.component.wasm blob is the concrete surface for
/// that gap — its `Canon::ResourceDrop(TypeIdx(38))` names the
/// `component` resource imported from `wasmcm:host/component-runtime`.
#[derive(Debug)]
enum ResourceSlot<'a> {
    /// A locally-declared resource with a parser-minted [`ResourceId`]
    /// and a known `rep` [`wasmcm_ir::CoreValType`].
    Defined(&'a wasmcm_ir::types::DefinedResource),
    /// A host-imported (abstract) resource. Identity is keyed by the
    /// top-level import that carries it plus the export name inside
    /// that import's instance-type body. Aliases sharing the same key
    /// resolve to the same synthesized [`ResourceId`] so a single
    /// [`ResourceTable`] backs them all.
    ///
    /// The rep is unknowable at the guest side (host chose it); the
    /// runtime uses [`wasmcm_ir::CoreValType::I32`] as a placeholder
    /// because imported resources can only appear in `Canon::Resource
    /// Drop` (never `.New`/`.Rep` per CM spec), and drop only touches
    /// slot bookkeeping — the rep is never read out.
    Imported {
        /// Top-level import ordinal (into `component.imports`) whose
        /// instance-type body declares this resource.
        source_import: u32,
        /// Export name inside that instance-type body.
        source_name: wasmcm_ir::StringId,
    },
}

/// Resolve a component-level `TypeIdx` through the alias chain to the
/// resource-slot it names, if any.
///
/// Handles the three [`Origin`] shapes that can land at a resource:
/// - `Origin::Definition(k)` — direct lookup in `component.types`.
/// - `Origin::Alias(k)` with `Alias::InstanceExport { sort: Type, .. }`
///   projecting from an *imported* instance whose instance-type body
///   declares the export as either `Type(SubResource)` (abstract) or
///   an inline `Type(TypeDef::Resource(_))` body.
/// - `Origin::Import(k)` when the top-level import is itself a
///   `TypeBound::SubResource` (bare type import — rarer than the
///   instance-then-alias pattern).
///
/// Everything else (nested-instance projections, outer aliases, etc.)
/// returns `None` — those shapes can be lifted incrementally as
/// concrete corpora surface them. Unresolved slots keep flowing into
/// the same `UnknownResourceType` diagnostic the pre-Wall-12 path
/// produced, so nothing silently regresses.
pub(crate) fn resolve_resource_slot(
    component: &Component,
    ty: TypeIdx,
) -> Option<ResourceSlot<'_>> {
    let resolved = component.types_by_idx.get(ty.0 as usize)?;
    match resolved.origin {
        Origin::Definition(k) => match component.types.get(k as usize)? {
            TypeDef::Resource(ResourceType::Defined(dr)) => Some(ResourceSlot::Defined(dr)),
            _ => None,
        },
        Origin::Alias(k) => {
            let alias = component.aliases.get(k as usize)?;
            let (instance_ord, wanted_name) = match alias {
                Alias::InstanceExport {
                    sort: SortTag::Type,
                    instance,
                    name,
                } => (*instance, *name),
                _ => return None,
            };
            let inst_entry = component.instances_by_idx.get(instance_ord as usize)?;
            let import_ordinal = match inst_entry.origin {
                Origin::Import(k) => k,
                // Nested-instance / outer projections not yet wired.
                _ => return None,
            };
            let imp = component.imports.get(import_ordinal as usize)?;
            let inst_ty_idx = match imp.ty {
                ExternType::Instance(idx) => idx,
                _ => return None,
            };
            // Instance-type bodies at import sites typically use
            // Origin::Definition; alias-projected instance types are
            // rarer but supported by chaining resolve_type_def only
            // for the Definition shape.
            let inst_body = match resolve_type_def(component, inst_ty_idx)? {
                TypeDef::Instance(b) => b,
                _ => return None,
            };
            // Build the instance-body's local type space so the
            // `Export { ty: Type(Eq(K)) }` arm below can chase to
            // an inline `Type(Resource)` sibling declaration.  The
            // walk counts Type / Alias(sort=Type) / Export{ty:Type(bound)}
            // decls positionally, matching the wire's
            // `resolve_interface_func_slot`-style enumeration.
            let mut local_types: alloc::vec::Vec<Option<TypeDef>> =
                alloc::vec::Vec::new();
            for decl in inst_body.decls.iter() {
                match decl {
                    InstanceTypeDecl::Type(body) => {
                        local_types.push(Some((**body).clone()));
                    }
                    InstanceTypeDecl::Alias(
                        Alias::InstanceExport {
                            sort: SortTag::Type,
                            ..
                        }
                        | Alias::Outer {
                            sort: wasmcm_ir::OuterSortTag::Type,
                            ..
                        },
                    ) => {
                        local_types.push(None);
                    }
                    InstanceTypeDecl::Export {
                        ty: wasmcm_ir::ComponentTypeExtern::Type(bound),
                        ..
                    } => match bound {
                        wasmcm_ir::TypeBound::Eq(target) => {
                            let inner =
                                local_types.get(target.0 as usize).and_then(Clone::clone);
                            local_types.push(inner);
                        }
                        wasmcm_ir::TypeBound::SubResource => {
                            local_types.push(None);
                        }
                    },
                    _ => {}
                }
            }
            for decl in inst_body.decls.iter() {
                match decl {
                    InstanceTypeDecl::Export { name, ty }
                        if *name == wanted_name =>
                    {
                        match ty {
                            wasmcm_ir::ComponentTypeExtern::Type(
                                wasmcm_ir::TypeBound::SubResource,
                            ) => {
                                return Some(ResourceSlot::Imported {
                                    source_import: import_ordinal,
                                    source_name: wanted_name,
                                });
                            }
                            wasmcm_ir::ComponentTypeExtern::Type(
                                wasmcm_ir::TypeBound::Eq(target),
                            ) => {
                                // `type (eq K)` — chase K in the local
                                // type space.  When it resolves to an
                                // inline `Type(Resource)` sibling
                                // (common wasi:io shape: inline
                                // `Type(Resource)` at position K, then
                                // `Export { name: "error", ty: Type(Eq(K)) }`),
                                // return Some so the flatten walker
                                // treats the projection as a handle.
                                if let Some(Some(TypeDef::Resource(_))) =
                                    local_types.get(target.0 as usize)
                                {
                                    return Some(ResourceSlot::Imported {
                                        source_import: import_ordinal,
                                        source_name: wanted_name,
                                    });
                                }
                                return None;
                            }
                            _ => return None,
                        }
                    }
                    _ => {}
                }
            }
            None
        }
        Origin::Import(k) => {
            let imp = component.imports.get(k as usize)?;
            if let ExternType::Type(wasmcm_ir::TypeBound::SubResource) = imp.ty {
                // Bare `(import "..." (type (sub resource)))` at the
                // component level — synthesise a per-import identity
                // (no name, so re-use the empty string id in a way
                // that stays stable within the component: use the
                // import ordinal as the discriminator via
                // source_name = StringId(u32::MAX) sentinel).
                //
                // No concrete corpus we've seen uses this shape yet
                // (imports typically wrap resources in an interface
                // instance), but the arm keeps the resolver
                // symmetric with `Origin::Alias`.
                return Some(ResourceSlot::Imported {
                    source_import: k,
                    source_name: wasmcm_ir::StringId(u32::MAX),
                });
            }
            None
        }
        _ => None,
    }
}

/// Walk `component.types_by_idx` and build the pair of maps that
/// [`CanonResourceRegistry`] initially wants: one empty [`ResourceTable`]
/// per resource identity the component names (keyed by [`ResourceId`]),
/// and a `typeidx-slot -> ResourceId` reverse index.
///
/// Wall 12: covers three flavours of resource-naming slot uniformly —
///
/// - `Origin::Definition -> TypeDef::Resource(Defined)` (M6 baseline)
/// - `Origin::Alias -> InstanceExport(instance=<imported>, name)`
///   projecting a `sub resource` export — the shape wit-bindgen 0.36+
///   emits when the component uses an imported resource type
/// - `Origin::Import -> Type(SubResource)` (bare type-import; rarer)
///
/// For imported resources the identity is synthesised keyed on
/// `(source_import, source_name)` so multiple aliases projecting the
/// same host resource share a single [`ResourceTable`]. Synthetic ids
/// live in the reserved scope `u32::MAX`; the definer-scope space
/// starts at 0 and monotonically increases via [`ScopeAllocator`], so
/// the two never collide in practice.
///
/// Split into a free function so both the initial construction (in
/// `instantiate_with_ref_imports`, ahead of the core-instance loop that
/// synthesises resource-canon trampolines) and any future re-scan can
/// share the same walk. Deliberately does NOT resolve dtor
/// `CoreFuncIdx`s to `FuncHandle`s: dtor bodies live inside core
/// instances that have not been materialised yet at the first call
/// site. See the caller-side note in `instantiate_with_ref_imports` for
/// the resolution timing.
fn build_resource_id_index(
    component: &Component,
    owner: InstanceOwner,
    parent: Option<&ParentInstantiationContext>,
) -> (BTreeMap<ResourceId, ResourceTable>, BTreeMap<u32, ResourceId>) {
    let mut tables: BTreeMap<ResourceId, ResourceTable> = BTreeMap::new();
    let mut type_idx_to_id: BTreeMap<u32, ResourceId> = BTreeMap::new();
    // Deduplicate synthetic ids for aliased/imported resources so N
    // aliases to the same underlying import share a single table.
    let mut imported_to_id: BTreeMap<(u32, u32), ResourceId> = BTreeMap::new();
    let mut next_synth_slot: u32 = 0;
    let type_space_len = component.types_by_idx.len();
    for i in 0..type_space_len {
        #[allow(clippy::cast_possible_truncation)]
        let ty_idx = TypeIdx(i as u32);
        match resolve_resource_slot(component, ty_idx) {
            Some(ResourceSlot::Defined(dr)) => {
                #[allow(clippy::cast_possible_truncation)]
                let key = i as u32;
                type_idx_to_id.insert(key, dr.id);
                tables
                    .entry(dr.id)
                    .or_insert_with(|| ResourceTable::new(dr.rep, owner));
            }
            Some(ResourceSlot::Imported {
                source_import,
                source_name,
            }) => {
                #[allow(clippy::cast_possible_truncation)]
                let key = i as u32;
                // Session-13 fix (path #1): if we're a nested
                // component and this "imported" resource type was
                // satisfied at the parent's instantiate site by a
                // parent-side TypeIdx that resolves to a *defined*
                // resource in the parent's registry, adopt the
                // parent's `ResourceId` verbatim. That way the
                // wit-bindgen 0.60 shim-component pattern — where
                // `import-type-view-session` is satisfied by the
                // outer's `$view-session` (real Defined resource)
                // — routes through the SAME table the outer's guest
                // core writes to via `resource.new`. Without this,
                // the shim would synthesize a fresh imported-scope
                // id (`component_scope == u32::MAX`) and every host-
                // facing method call would find an empty table.
                if let Some(parent_id) = parent
                    .and_then(|p| p.resource_id_for_import(component, source_import))
                {
                    type_idx_to_id.insert(key, parent_id);
                    continue;
                }
                let import_key = (source_import, source_name.0);
                let id = *imported_to_id.entry(import_key).or_insert_with(|| {
                    let slot = next_synth_slot;
                    next_synth_slot = next_synth_slot.saturating_add(1);
                    ResourceId::new(u32::MAX, slot)
                });
                type_idx_to_id.insert(key, id);
                // Placeholder rep — imported resources are host-side
                // representations the guest never reads via `resource.
                // rep`; only `resource.drop` touches the table for
                // slot bookkeeping, and drop is rep-agnostic.
                tables
                    .entry(id)
                    .or_insert_with(|| ResourceTable::new(wasmcm_ir::CoreValType::I32, owner));
            }
            None => {}
        }
    }
    (tables, type_idx_to_id)
}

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
    resources: SharedResourceRegistry,
    /// Import-name -> outer TypeIdx, for the subset of the nested
    /// component's imports that were satisfied by
    /// [`RefImportSource::Type`] (a type-typed import). Populated
    /// only for those slots; other imports (Instance, HostCallback,
    /// Func) don't participate in resource-id propagation.
    type_import_bindings: BTreeMap<String, TypeIdx>,
    /// Snapshot of the outer's `type_idx_to_id` at instantiate time,
    /// so the nested can resolve `type_import_bindings[name]` to a
    /// `ResourceId` without acquiring the shared registry lock.
    /// Session-14 moved the map off the shared registry and made it
    /// immutable-after-build per instance, so an `Arc` clone (not a
    /// deep snapshot) is sufficient.
    outer_type_idx_to_id: Arc<BTreeMap<u32, ResourceId>>,
    /// Reference to the parent's parsed component so we can walk the
    /// nested's imports by ordinal back to their wire name (the key
    /// into `type_import_bindings`).
    nested_component_marker: core::marker::PhantomData<&'a ()>,
}

impl<'a> ParentInstantiationContext<'a> {
    /// Given a nested-component import ordinal `k` (the argument
    /// passed to `Origin::Import(k)` inside the nested's
    /// [`resolve_resource_slot`]), locate the outer's `ResourceId`
    /// that was supplied to satisfy that import, if any.
    fn resource_id_for_import(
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
struct ComponentTypeResolver<'a>(&'a Component);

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
enum RuntimeCoreInstance {
    Engine(InstanceHandle),
    Inline(InlineCoreInstance),
}

/// Bag-of-exports side of [`RuntimeCoreInstance`]. Each per-sort map
/// keys `String` (the export name) to a concrete engine-issued handle,
/// resolved once at instantiate time.
#[derive(Default)]
struct InlineCoreInstance {
    funcs: BTreeMap<String, FuncHandle>,
    mems: BTreeMap<String, MemoryHandle>,
    tables: BTreeMap<String, TableHandle>,
    globals: BTreeMap<String, GlobalHandle>,
    /// Diagnostic-only: for each func name in the bag, a short
    /// description of the `component.core_funcs[cfx].origin` that
    /// produced the handle (`Alias(#N)` or `Canon(#N)`).  Consulted
    /// only on the bag-of-exports type-mismatch failure path so the
    /// operator can trace WHICH canon-lower ordinal or WHICH alias
    /// emitted the wrong-shape entry.
    func_origins: BTreeMap<String, String>,
}

impl core::fmt::Debug for RuntimeCoreInstance {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Engine(h) => f.debug_tuple("Engine").field(h).finish(),
            Self::Inline(_) => f.write_str("Inline(<bag-of-exports>)"),
        }
    }
}

/// Task-67: walk a target core module's declared imports ourselves,
/// straight off the module bytes.
///
/// [`RuntimeState::instantiate`] used to consult
/// [`wasmcm_host_api::engine::HostEngine::module_imports`] for this; the
/// WIT-native embedder lanes' `host-module-import-at` implementations
/// (Node's `transport-impl.mjs`, JVM's `JvmTransportPrimitives.java`)
/// serve a header-only descriptor row with an empty
/// `decode_extern_type` payload, so
/// `wasmcm_runtime_guest::host_engine::HostEngineWasm::module_imports`
/// skips every row and returns an empty [`Vec`]. The runtime then
/// walked zero declared imports, produced an empty [`ExternImport`]
/// slice, and — post-Task-61A — routed it through
/// `host-instantiate-with-imports` where the host tripped a
/// `LinkError` (Node harness receipt:
/// `NODE_LANE_WASMCM_RUNTIME_EMPTY_IMPORTS_FRAME_GAP`; JVM WIT-native
/// lane sees the same).
///
/// The wasmcm-runtime crate already owns the raw core-module bytes
/// (they live on [`wasmcm_ir::CoreModule::bytes`] after parse); the
/// fix is to introspect them directly via [`wasmparser::Parser`], the
/// same parser the enclosing `wasmcm_parser` crate uses. Doing the
/// walk here decouples the runtime from any single engine's
/// introspection quality, which is the right architectural stance
/// regardless — the runtime knows what it planned; the engine is a
/// wire endpoint, not a source of truth.
///
/// Returns imports in wire order. Tag imports (rare, exception-
/// handling proposal) are skipped — the runtime does not wire them at
/// this milestone and `extern_binding_from_source` has no arm for
/// them.
fn parse_core_module_imports(
    bytes: &[u8],
) -> Result<Vec<(ImportKey, wasmcm_host_api::ExternalType)>, RuntimeError> {
    use wasmparser::{CompositeInnerType, Parser, Payload};

    let mut func_types: Vec<wasmcm_host_api::FuncType> = Vec::new();
    let mut imports: Vec<(ImportKey, wasmcm_host_api::ExternalType)> = Vec::new();

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| {
            RuntimeError::Unsupported(alloc::format!(
                "core-module import walk: parser payload error: {e}"
            ))
        })?;
        match payload {
            Payload::TypeSection(reader) => {
                for rec_group in reader {
                    let rg = rec_group.map_err(|e| {
                        RuntimeError::Unsupported(alloc::format!(
                            "core-module import walk: type-section rec-group error: {e}"
                        ))
                    })?;
                    for sub in rg.types() {
                        // Only func subtypes contribute a signature we
                        // can round-trip; GC subtypes (array/struct)
                        // occupy a type index but never back a core-
                        // level import at this milestone. Push an empty
                        // placeholder so type-index -> func-type
                        // lookups stay positional.
                        if let CompositeInnerType::Func(ft) = &sub.composite_type.inner {
                            let params: Vec<wasmcm_host_api::ValType> = ft
                                .params()
                                .iter()
                                .copied()
                                .map(core_valtype_from_wasmparser)
                                .collect();
                            let results: Vec<wasmcm_host_api::ValType> = ft
                                .results()
                                .iter()
                                .copied()
                                .map(core_valtype_from_wasmparser)
                                .collect();
                            func_types.push(wasmcm_host_api::FuncType { params, results });
                        } else {
                            func_types.push(wasmcm_host_api::FuncType {
                                params: Vec::new(),
                                results: Vec::new(),
                            });
                        }
                    }
                }
            }
            Payload::ImportSection(reader) => {
                for group in reader {
                    let group = group.map_err(|e| {
                        RuntimeError::Unsupported(alloc::format!(
                            "core-module import walk: import-section group error: {e}"
                        ))
                    })?;
                    match group {
                        wasmparser::Imports::Single(_, imp) => {
                            if let Some((key, ext)) = extern_from_wasmparser_import(
                                imp.module,
                                imp.name,
                                imp.ty,
                                &func_types,
                            ) {
                                imports.push((key, ext));
                            }
                        }
                        wasmparser::Imports::Compact1 { module, items } => {
                            for item in items {
                                let item = item.map_err(|e| {
                                    RuntimeError::Unsupported(alloc::format!(
                                        "core-module import walk: compact1 item error: {e}"
                                    ))
                                })?;
                                if let Some((key, ext)) = extern_from_wasmparser_import(
                                    module,
                                    item.name,
                                    item.ty,
                                    &func_types,
                                ) {
                                    imports.push((key, ext));
                                }
                            }
                        }
                        wasmparser::Imports::Compact2 { module, ty, names } => {
                            for name in names {
                                let name = name.map_err(|e| {
                                    RuntimeError::Unsupported(alloc::format!(
                                        "core-module import walk: compact2 name error: {e}"
                                    ))
                                })?;
                                if let Some((key, ext)) = extern_from_wasmparser_import(
                                    module, name, ty, &func_types,
                                ) {
                                    imports.push((key, ext));
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(imports)
}

/// Shared translation from a single wasmparser core-import (module,
/// name, type) triple to the host-api's [`ImportKey`] + [`ExternalType`]
/// pair the rest of `parse_core_module_imports` accumulates. Kept as
/// a free function so the three `Imports` shape arms (Single /
/// Compact1 / Compact2) reuse one path.
fn extern_from_wasmparser_import(
    module: &str,
    name: &str,
    ty: wasmparser::TypeRef,
    func_types: &[wasmcm_host_api::FuncType],
) -> Option<(ImportKey, wasmcm_host_api::ExternalType)> {
    let key = ImportKey {
        module: module.to_string(),
        name: name.to_string(),
    };
    let ext = match ty {
        wasmparser::TypeRef::Func(idx) | wasmparser::TypeRef::FuncExact(idx) => {
            let ft = func_types
                .get(idx as usize)
                .cloned()
                .unwrap_or(wasmcm_host_api::FuncType {
                    params: Vec::new(),
                    results: Vec::new(),
                });
            wasmcm_host_api::ExternalType::Func(ft)
        }
        wasmparser::TypeRef::Memory(mt) => {
            wasmcm_host_api::ExternalType::Memory(wasmcm_host_api::MemoryType {
                min_pages: mt.initial,
                max_pages: mt.maximum,
                shared: mt.shared,
                is64: mt.memory64,
            })
        }
        wasmparser::TypeRef::Table(tt) => {
            wasmcm_host_api::ExternalType::Table(wasmcm_host_api::TableType {
                element: core_valtype_from_wasmparser(wasmparser::ValType::Ref(tt.element_type)),
                #[allow(clippy::cast_possible_truncation)]
                min: tt.initial as u32,
                #[allow(clippy::cast_possible_truncation)]
                max: tt.maximum.map(|m| m as u32),
            })
        }
        wasmparser::TypeRef::Global(gt) => {
            wasmcm_host_api::ExternalType::Global(wasmcm_host_api::GlobalType {
                content: core_valtype_from_wasmparser(gt.content_type),
                mutable: gt.mutable,
            })
        }
        // Tag imports are not wired by the runtime today — silently
        // drop rather than surface a hard error (matches the guest-
        // side decoder's arm-skip posture).
        wasmparser::TypeRef::Tag(_) => return None,
    };
    Some((key, ext))
}

/// Recognise the `wasm-component-ld` reactor start-shim pattern in a
/// core-module's raw bytes.
///
/// wasm-component-ld emits a fourth core module inside every reactor
/// component whose sole purpose is to fire `_initialize` on the main
/// workload via the wasm `(start)` section:
///
/// ```wasm
/// (core module $start-shim-module
///   (type (func))
///   (import "" "" (func 0 (type 0)))
///   (start 0)
/// )
/// ```
///
/// Under `WebAssembly.instantiate` the start section runs eagerly
/// inside the instantiate call — but that call has no
/// `WebAssembly.promising` frame surrounding it under JSPI, so any
/// Suspending WASI import the start function transitively reaches
/// (e.g. a C++ ctor calling `getenv`) traps mid-way with "trying to
/// suspend without a promising frame". The `_initialize` guard flag
/// gets set (partial success) but `__wasm_call_ctors` never
/// completes, leaving `static const T FOO = f();` globals at BSS
/// zero. See `docs/reactor-init.md` for the full trace.
///
/// The workaround: skip this shim's instantiation entirely, resolve
/// its start-target import to a `FuncHandle`, and invoke that
/// handle via `HostEngine::call` after the whole instantiate
/// pipeline settles. `HostEngine::call` on the WIT-native lane
/// routes through the host's Promising-wrapped export invocation
/// path, so Suspending WASI imports have a boundary to yield to.
///
/// Returns `Some(start_func_import_idx)` if the module is exactly
/// the shim shape: one import (any name — we don't lock in the
/// convention that it's `("" "")`, since a future toolchain rev
/// might pick something else), zero exports, one start section
/// pointing at that import. Legitimate workloads with start
/// sections don't match this shape (they have real exports).
fn detect_wasi_reactor_start_shim(bytes: &[u8]) -> Option<u32> {
    use wasmparser::{Parser, Payload};

    let mut n_func_imports: u32 = 0;
    let mut n_non_func_imports: u32 = 0;
    let mut n_exports: u32 = 0;
    let mut start_func: Option<u32> = None;

    // wasmparser's ImportSectionReader yields `Imports` (an enum with
    // Single/Compact1/Compact2 shapes for the various wasm binary
    // encodings). Rather than duplicate that dispatch, walk each
    // sub-form and count what kind of import it is.
    let mut count_import_kind = |ty: wasmparser::TypeRef| {
        match ty {
            wasmparser::TypeRef::Func(_) => n_func_imports += 1,
            _ => n_non_func_imports += 1,
        }
    };

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.ok()?;
        match payload {
            Payload::ImportSection(reader) => {
                for group in reader {
                    let group = group.ok()?;
                    match group {
                        wasmparser::Imports::Single(_, imp) => {
                            count_import_kind(imp.ty);
                        }
                        wasmparser::Imports::Compact1 { items, .. } => {
                            for item in items {
                                let item = item.ok()?;
                                count_import_kind(item.ty);
                            }
                        }
                        wasmparser::Imports::Compact2 { ty, names, .. } => {
                            // All entries under Compact2 share the
                            // same TypeRef; multiply by the name count.
                            let mut n_names: u32 = 0;
                            for _ in names { n_names += 1; }
                            for _ in 0..n_names { count_import_kind(ty); }
                        }
                    }
                }
            }
            Payload::ExportSection(reader) => {
                for _ in reader { n_exports += 1; }
            }
            Payload::StartSection { func, .. } => {
                start_func = Some(func);
            }
            _ => { /* skip other sections */ }
        }
    }

    // All conditions must hold:
    //   - the module has a start section
    //   - there is exactly one import and it's a func
    //   - the module has NO exports (legitimate workloads that use
    //     wasm-start for their own init still export things; the
    //     shim is a pure driver with nothing to offer)
    //   - the start function IS the imported one (index 0)
    if let Some(fn_idx) = start_func {
        if n_func_imports == 1
            && n_non_func_imports == 0
            && n_exports == 0
            && fn_idx == 0
        {
            return Some(fn_idx);
        }
    }
    None
}

/// Translate a `wasmparser::ValType` into the host-api's
/// [`wasmcm_host_api::ValType`] discriminator, mirroring
/// `wasmcm_parser::types::translate_core_valtype`. Non-scalar
/// reference types collapse to the coarse FuncRef/ExternRef
/// distinction — good enough because
/// [`extern_binding_from_source`] never inspects the inner type
/// beyond the outer variant tag.
fn core_valtype_from_wasmparser(v: wasmparser::ValType) -> wasmcm_host_api::ValType {
    use wasmparser::ValType as WpVal;
    match v {
        WpVal::I32 => wasmcm_host_api::ValType::I32,
        WpVal::I64 => wasmcm_host_api::ValType::I64,
        WpVal::F32 => wasmcm_host_api::ValType::F32,
        WpVal::F64 => wasmcm_host_api::ValType::F64,
        WpVal::V128 => wasmcm_host_api::ValType::V128,
        WpVal::Ref(r) => {
            if r.is_func_ref() {
                wasmcm_host_api::ValType::FuncRef
            } else {
                wasmcm_host_api::ValType::ExternRef
            }
        }
    }
}

/// Build an [`ExternBinding`] for one core-module import satisfied by
/// looking up `name` on the arg-supplied source core-instance. Used by
/// the `CoreInstance::Instantiate` arm to satisfy the target module's
/// imports (both engine- and inline-instance sources are supported).
///
/// The `expected_ty` is the extern-type the target module declared;
/// we only refuse when the source doesn't have the named item — the
/// engine's own `instantiate` re-typechecks the produced binding, so
/// the second cross-check would be redundant here.
fn extern_binding_from_source(
    src: &RuntimeCoreInstance,
    name: &str,
    expected_ty: &wasmcm_host_api::ExternalType,
    key: &ImportKey,
) -> Result<ExternBinding, RuntimeError> {
    match expected_ty {
        wasmcm_host_api::ExternalType::Func(_) => match src {
            RuntimeCoreInstance::Inline(inline) => inline
                .funcs
                .get(name)
                .copied()
                .map(ExternBinding::CoreFunc)
                .ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "instantiate arg for ({m} :: {n}) has no matching func export \
                         '{name}' on the source inline core-instance",
                        m = key.module,
                        n = key.name,
                    ))
                }),
            RuntimeCoreInstance::Engine(_) => Err(RuntimeError::Unsupported(alloc::format!(
                "instantiate arg for ({m} :: {n}) targets an engine-backed core \
                 instance — resolving the export on the fly needs a &mut engine which \
                 the arg-binding helper does not carry; wrap the source through an \
                 explicit alias if you hit this",
                m = key.module,
                n = key.name,
            ))),
        },
        wasmcm_host_api::ExternalType::Memory(_) => match src {
            RuntimeCoreInstance::Inline(inline) => inline
                .mems
                .get(name)
                .copied()
                .map(ExternBinding::Memory)
                .ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "instantiate arg for ({m} :: {n}) has no matching memory export \
                         '{name}' on the source inline core-instance",
                        m = key.module,
                        n = key.name,
                    ))
                }),
            RuntimeCoreInstance::Engine(_) => Err(RuntimeError::Unsupported(alloc::format!(
                "instantiate arg for ({m} :: {n}) targets an engine-backed core \
                 instance for a memory import — same limitation as the Func arm",
                m = key.module,
                n = key.name,
            ))),
        },
        wasmcm_host_api::ExternalType::Table(_) => match src {
            RuntimeCoreInstance::Inline(inline) => inline
                .tables
                .get(name)
                .copied()
                .map(ExternBinding::Table)
                .ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "instantiate arg for ({m} :: {n}) has no table export '{name}'",
                        m = key.module,
                        n = key.name,
                    ))
                }),
            RuntimeCoreInstance::Engine(_) => Err(RuntimeError::Unsupported(alloc::format!(
                "instantiate arg for ({m} :: {n}) targets an engine-backed core \
                 instance for a table import",
                m = key.module,
                n = key.name,
            ))),
        },
        wasmcm_host_api::ExternalType::Global(_) => match src {
            RuntimeCoreInstance::Inline(inline) => inline
                .globals
                .get(name)
                .copied()
                .map(ExternBinding::Global)
                .ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "instantiate arg for ({m} :: {n}) has no global export '{name}'",
                        m = key.module,
                        n = key.name,
                    ))
                }),
            RuntimeCoreInstance::Engine(_) => Err(RuntimeError::Unsupported(alloc::format!(
                "instantiate arg for ({m} :: {n}) targets an engine-backed core \
                 instance for a global import",
                m = key.module,
                n = key.name,
            ))),
        },
    }
}

/// Build a structural fingerprint of the func type for use as an
/// [`AdapterCacheKey`] component. Resolves every `ValType::Ref` through
/// the component's type space so components that share the same wire
/// shape but differ in type-idx layout hit the same cache row.
///
/// Returns `None` if any nested ref cannot be resolved to a defined
/// value type — caller should treat that as "not eligible for the
/// generated path" and fall back to the interpreter without caching.
fn fingerprint_func_type(component: &Component, ty: &FuncType) -> Option<FuncTypeFingerprint> {
    let mut params = alloc::vec::Vec::with_capacity(ty.params.len());
    for (_, vt) in &ty.params {
        params.push(fingerprint_val_type(component, vt)?);
    }
    let result = match &ty.result {
        None => None,
        Some(vt) => Some(fingerprint_val_type(component, vt)?),
    };
    Some(FuncTypeFingerprint {
        params,
        result,
        is_async: ty.is_async,
    })
}

fn fingerprint_val_type(component: &Component, vt: &ValType) -> Option<DefValFingerprint> {
    match vt {
        ValType::Prim(p) => Some(DefValFingerprint::Prim(prim_tag(*p))),
        ValType::Ref(idx) => match resolve_type_def(component, *idx)? {
            TypeDef::Defined(dvt) => fingerprint_def_val(component, dvt),
            _ => None,
        },
    }
}

fn fingerprint_def_val(component: &Component, dvt: &DefValType) -> Option<DefValFingerprint> {
    match dvt {
        DefValType::Prim(p) => Some(DefValFingerprint::Prim(prim_tag(*p))),
        DefValType::Record(fields) => {
            let mut out = alloc::vec::Vec::with_capacity(fields.len());
            for f in fields {
                out.push(fingerprint_val_type(component, &f.ty)?);
            }
            Some(DefValFingerprint::Record(out))
        }
        DefValType::Tuple(elements) => {
            let mut out = alloc::vec::Vec::with_capacity(elements.len());
            for e in elements {
                out.push(fingerprint_val_type(component, e)?);
            }
            Some(DefValFingerprint::Tuple(out))
        }
        DefValType::Flags(labels) => {
            Some(DefValFingerprint::Flags(u32::try_from(labels.len()).ok()?))
        }
        DefValType::Enum(cases) => Some(DefValFingerprint::Enum(u32::try_from(cases.len()).ok()?)),
        DefValType::Variant(cases) => {
            let mut out = alloc::vec::Vec::with_capacity(cases.len());
            for c in cases {
                let payload = match &c.ty {
                    None => None,
                    Some(vt) => Some(fingerprint_val_type(component, vt)?),
                };
                out.push(payload);
            }
            Some(DefValFingerprint::Variant(out))
        }
        DefValType::Option(inner) => Some(DefValFingerprint::Option(alloc::boxed::Box::new(
            fingerprint_val_type(component, inner)?,
        ))),
        DefValType::Result { ok, err } => {
            let ok_fp = match ok {
                None => None,
                Some(vt) => Some(alloc::boxed::Box::new(fingerprint_val_type(component, vt)?)),
            };
            let err_fp = match err {
                None => None,
                Some(vt) => Some(alloc::boxed::Box::new(fingerprint_val_type(component, vt)?)),
            };
            Some(DefValFingerprint::Result {
                ok: ok_fp,
                err: err_fp,
            })
        }
        DefValType::Own(_) | DefValType::Borrow(_) => Some(DefValFingerprint::Handle),
        DefValType::List(_)
        | DefValType::Stream(_)
        | DefValType::Future(_)
        | DefValType::Map { .. }
        | DefValType::FixedLengthList { .. }
        | DefValType::ErrorContext => Some(DefValFingerprint::Unsupported),
    }
}

const fn prim_tag(p: PrimValType) -> u8 {
    match p {
        PrimValType::Bool => 0,
        PrimValType::S8 => 1,
        PrimValType::U8 => 2,
        PrimValType::S16 => 3,
        PrimValType::U16 => 4,
        PrimValType::S32 => 5,
        PrimValType::U32 => 6,
        PrimValType::S64 => 7,
        PrimValType::U64 => 8,
        PrimValType::F32 => 9,
        PrimValType::F64 => 10,
        PrimValType::Char => 11,
        PrimValType::String => 12,
        PrimValType::ErrorContext => 13,
    }
}

/// Fold a [`GenError`] into a short static reason string suitable for
/// storing on [`GeneratedAdapter::Deferred`]. Keeping this static
/// avoids threading owned strings through the bind-time hot path.
///
/// The `GenError` enum is `#[non_exhaustive]` so the `_` arm keeps
/// this total across future generator-side additions — the runtime
/// still folds unknown arms into a generic "deferred" reason and
/// falls back to the interpreter cleanly.
fn gen_error_reason(err: &GenError) -> &'static str {
    match err {
        GenError::UnsupportedAggregate { reason }
        | GenError::MemoryModeNotYetImplemented { reason }
        | GenError::UnsupportedFeature { reason } => reason,
        GenError::UnresolvedTypeRef { .. } => "unresolved type ref (component type-space gap)",
        _ => "adapter generator returned an unrecognised error variant",
    }
}

impl<E: HostEngine> Runtime<E> {
    /// Construct a new runtime around `engine`.
    ///
    /// The generated-adapter path is enabled by default
    /// ([`AdapterPolicy::AutoCompile`]) — every canon-lift-backed
    /// export whose shape the R1 generator accepts is fed through
    /// [`wasmcm_adapter_gen::generate_lift_adapter`] at bind time and
    /// the resulting core-Wasm bytes are compiled via
    /// [`HostEngine::compile`]. See [`Self::set_adapter_policy`] to
    /// switch it off for callers that want the pre-M10 behaviour.
    #[must_use]
    pub fn new(engine: E) -> Self {
        Self {
            engine,
            next_instance_id: 0,
            adapter_cache: BTreeMap::new(),
            adapter_policy: AdapterPolicy::AutoCompile,
            plan_enabled: true,
            reentrancy: reentrancy::ReentrancyGuard::new(),
            async_task: Arc::new(nospin::Mutex::new(AsyncTaskTable::default())),
            trampoline_plan_used_count: Arc::new(AtomicUsize::new(0)),
            trampoline_plan_fallback_count: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Override the generated-adapter policy. See [`AdapterPolicy`]
    /// for the two arms — the default is [`AdapterPolicy::AutoCompile`],
    /// callers that want pre-M10 behaviour (no generation at bind
    /// time, straight to the interpreter path) opt into
    /// [`AdapterPolicy::Disabled`].
    pub const fn set_adapter_policy(&mut self, policy: AdapterPolicy) {
        self.adapter_policy = policy;
    }

    /// The current generated-adapter policy.
    #[must_use]
    pub const fn adapter_policy(&self) -> AdapterPolicy {
        self.adapter_policy
    }

    /// M10 R3 (ADR-007): toggle the precompiled marshal plan.
    ///
    /// The plan is enabled by default. Disabling it — via
    /// `set_marshal_plan_enabled(false)` — keeps every other R3 wire
    /// intact (adapter still compiled, adapter still dispatched via
    /// the wasmtime frame) but forces the call-time marshalling to go
    /// through the interpreter walker in
    /// `marshal::lower_flat_value` / `marshal::lift_flat_value` for
    /// both params and results.
    ///
    /// Bench harnesses use this to isolate the plan's contribution
    /// from the compiled-adapter wire's contribution. Product code
    /// SHOULD leave the default (`true`); the two paths return
    /// byte-identical results for the plan's covered surface (see
    /// `r3_plan_and_interpreter_agree_on_*` tests in
    /// `tests/m10_generated_adapter.rs`).
    pub const fn set_marshal_plan_enabled(&mut self, enabled: bool) {
        self.plan_enabled = enabled;
    }

    /// Whether the M10 R3 precompiled marshal plan is engaged for
    /// eligible exports. See [`Self::set_marshal_plan_enabled`].
    #[must_use]
    pub const fn marshal_plan_enabled(&self) -> bool {
        self.plan_enabled
    }

    /// How many unique `(FuncType, CanonOpts-fingerprint)` cache
    /// entries the runtime has compiled so far. Exposed so tests +
    /// benches can assert on adapter reuse across multiple
    /// instantiations of the same shape.
    #[must_use]
    pub fn adapter_cache_len(&self) -> usize {
        self.adapter_cache.len()
    }

    /// R3-Lower B1.2 (ADR-009 Phase 2): cumulative count of canon-lower
    /// trampoline invocations that took the [`plan::MarshalPlan`] fast
    /// path (built by [`Self::mint_host_callback_handle_with_local`]
    /// at mint time and used in the trampoline closure at call time
    /// via [`plan::lift_params_via_plan`] + [`plan::lower_result_via_plan`]).
    ///
    /// Together with [`Self::trampoline_plan_fallback_count`], this
    /// covers every `with_local` (memfree) trampoline dispatch: fast
    /// path when the plan built, fallback when it didn't. Zero on a
    /// fresh runtime; increments unconditionally when the plan
    /// short-circuits the interpreter walker.
    ///
    /// This is R3-Lower's honest observability wire — for a plan-
    /// covered signature (scalar / record / tuple / enum / flags /
    /// own / borrow), this counter equals the total call count for
    /// that trampoline. For memory-mode / variant / option / result
    /// signatures the plan is not built at mint time and every call
    /// increments the fallback counter instead. See ADR-009 §Phase 2.
    #[must_use]
    pub fn trampoline_plan_used_count(&self) -> usize {
        self.trampoline_plan_used_count.load(Ordering::Relaxed)
    }

    /// R3-Lower B1.2 (ADR-009 Phase 2): cumulative count of canon-lower
    /// trampoline invocations that fell through to the interpreter
    /// path — either because the plan build returned `None` for a
    /// shape outside the R3 covered surface at mint time, or because
    /// [`Self::marshal_plan_enabled`] was false at mint time.
    ///
    /// Symmetric to [`Self::trampoline_plan_used_count`]; see that
    /// method's docstring for the observability contract.
    #[must_use]
    pub fn trampoline_plan_fallback_count(&self) -> usize {
        self.trampoline_plan_fallback_count.load(Ordering::Relaxed)
    }

    /// ADR-015 test helper (`#[doc(hidden)]`, not part of the stable
    /// API): acquire a MAY_ENTER entry ticket for `owner` on this
    /// runtime's shared guard. Used by
    /// `tests/reentrancy_invariants.rs` to pin the Gap-A / Gap-C
    /// enforcement without needing a HostCallback with borrow-escaping
    /// closure state.
    ///
    /// The `class` argument routes through the D-009 pre-empt call
    /// classification — pass [`PreemptClass::Normal`] for the classic
    /// Gap-A / Gap-C shapes, [`PreemptClass::Preempt`] to observe the
    /// bypass path.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::ReentryIntoInstance`] if `owner` is already in
    /// the guard's active set and `class == PreemptClass::Normal` —
    /// same behaviour the runtime's own `call_export` gate sees.
    #[doc(hidden)]
    pub fn __reentrancy_test_enter(
        &self,
        owner: InstanceOwner,
        class: PreemptClass,
    ) -> Result<reentrancy::EntryTicket, RuntimeError> {
        self.reentrancy
            .try_enter(owner, "__reentrancy_test_enter", class)
    }

    /// Trap-recovery: clear EVERY entry on the runtime-scoped
    /// MAY_ENTER guard. Complements
    /// [`RuntimeInstance::force_release_reentry_entry_for_recovery`]
    /// for the case where a deep trap unwound tickets for multiple
    /// instances (outer→delegate→inner chain), and the caller doesn't
    /// hold every relevant instance handle.
    ///
    /// Returns the number of entries cleared. Zero on a clean guard —
    /// safe to call unconditionally at recovery time.
    ///
    /// # When NOT to call this
    ///
    /// See [`reentrancy::ReentrancyGuard::force_release_all_stale`] —
    /// same discipline as the per-instance variant. Do not call while
    /// any legitimate `call_export` is JSPI-parked.
    pub fn force_release_all_reentry_entries_for_recovery(&self) -> usize {
        self.reentrancy.force_release_all_stale()
    }

    /// Mint the next [`InstanceOwner`] ordinal, wrapping at
    /// `u32::MAX`. Called once per top-level or nested
    /// [`Self::instantiate_with_ref_imports`] invocation so every
    /// [`RuntimeInstance`] this runtime produces has a distinct
    /// identity that its [`ResourceTable`]s stamp on every entry.
    fn mint_instance_owner(&mut self) -> InstanceOwner {
        let id = self.next_instance_id;
        self.next_instance_id = self.next_instance_id.wrapping_add(1);
        InstanceOwner::new(id)
    }

    /// Borrow the underlying engine.
    pub const fn engine(&self) -> &E {
        &self.engine
    }

    /// Mutably borrow the underlying engine.
    pub const fn engine_mut(&mut self) -> &mut E {
        &mut self.engine
    }

    /// Instantiate a parsed component.
    ///
    /// The Component is taken as an [`Arc`] so [`RuntimeInstance`]
    /// can hold a strong reference for the recursive type-walker used
    /// by [`RuntimeInstance::call_export`]. Callers who no longer need
    /// their local handle can pass `Arc::new(component)` directly.
    ///
    /// # Flow
    ///
    /// 1. Reject any feature the runtime cannot honour at this
    ///    milestone (async, streams, futures, ...).
    /// 2. Compile each embedded core module via
    ///    [`HostEngine::compile`].
    /// 3. Instantiate each core-instance definition.
    /// 4. For each canon-lift-backed export, resolve its canon opts
    ///    into runtime handles and cache the resulting
    ///    internal export binding.
    ///
    /// This entry point calls [`Self::instantiate_with_imports`] with
    /// an empty imports map, so any component that declares
    /// component-level imports lands as
    /// [`RuntimeError::UnsatisfiedImport`].
    ///
    /// # Errors
    ///
    /// [`RuntimeError::Engine`] on adapter failures,
    /// [`RuntimeError::Unsupported`] for any out-of-scope construct,
    /// [`RuntimeError::UnsatisfiedImport`] when the component declares
    /// imports (use [`Self::instantiate_with_imports`] instead).
    pub fn instantiate(
        &mut self,
        component: Arc<Component>,
    ) -> Result<RuntimeInstance, RuntimeError> {
        self.instantiate_with_imports(component, BTreeMap::new())
    }

}

/// Test-only probe: drive `resolve_local_or_outer` on an outer
/// TypeIdx to observe the marshal-side projection walker's outcome.
/// Exists so out-of-workspace fixture-driven repros (e.g. the
/// opencv F.6 marshal repro) can observe the walker without going
/// through Runtime::instantiate. Not part of the public API.
#[doc(hidden)]
pub fn __marshal_probe_resolve_local_or_outer(
    component: &Component,
    idx: TypeIdx,
) -> Result<TypeDef, RuntimeError> {
    marshal::resolve_local_or_outer_public(component, None, idx)
        .map(|cow| cow.into_owned())
}

/// Test-only probe: run flatten_vt on a ValType through the same
/// path resolve_canon_opts exercises.  Complement to
/// [`__marshal_probe_resolve_local_or_outer`].
#[doc(hidden)]
pub fn __marshal_probe_flatten_vt(
    component: &Component,
    vt: &wasmcm_ir::ValType,
) -> Result<alloc::vec::Vec<wasmcm_canonical::CoreFlatType>, RuntimeError> {
    marshal::flatten_vt(component, vt)
}

impl<E: HostEngine> Runtime<E> {
    /// Instantiate a parsed component, supplying satisfying instances
    /// for each component-level import (M7 composition entry point).
    ///
    /// `imports` maps each import's wire name to an
    /// [`ImportedInstance`] whose exports satisfy the import. At
    /// instantiate time the runtime checks that every import in
    /// `component.imports` has a corresponding entry in the map and
    /// (for func-typed imports) that the referenced instance exports
    /// something under the same name. The mutable borrow on the
    /// [`ImportedInstance::Instance`] variant's `instance` field is
    /// only live for the duration of this call — the returned
    /// [`RuntimeInstance`] does not retain it.
    ///
    /// # Deferred at M7
    ///
    /// Once instantiation succeeds, cross-component *invocation*
    /// (guest code calling through a component-level func import) is
    /// still gated behind the dispatcher-callback wiring the host
    /// engine surface does not yet expose (see
    /// `wasmcm_host_api::FuncBinding::callback_id`). Any component
    /// that reaches for that path lands as
    /// [`RuntimeError::Unsupported`] at bind time — for example, a
    /// canon `lower` entry or a non-empty core-instance instantiate
    /// arg list will refuse. The API surface is stable; the runtime
    /// will grow the actual proxy wiring once the adapter can
    /// register a host-provided core func.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnsatisfiedImport`] if any component-level
    /// import name is missing from `imports`,
    /// [`RuntimeError::ImportedExportMissing`] if a supplied instance
    /// does not export the expected name,
    /// [`RuntimeError::Unsupported`] on out-of-scope constructs.
    // Signature dictated by the M7 API surface — the map is
    // consumed conceptually (the caller relinquishes it for the
    // duration of the call) even though internally we only read it.
    #[allow(clippy::needless_pass_by_value)]
    pub fn instantiate_with_imports(
        &mut self,
        component: Arc<Component>,
        imports: BTreeMap<String, ImportedInstance<'_>>,
    ) -> Result<RuntimeInstance, RuntimeError> {
        // ADR-0026 F.6 (2026-08-10): Component now always carries an
        // always-present `synthetic_type_store: Arc<spin::Mutex<...>>`
        // (populated by the projection walker on first use). No attach
        // step needed — the sidecar is there from parse time.
        // Convert the public enum into the crate-private
        // [`RefImportSource`] shape; the M7 API surface still asks
        // for `&mut` on the `Instance` variant for future-proofing
        // (cross-component invocation may one day mutate the source
        // instance), but every existing validation and delegate-binding
        // read-only op only needs `&`. Wall 2's `HostCallback` variant
        // is `Arc`-cloned so the eventual dispatcher lookup on the
        // built [`RuntimeInstance`] outlives the instantiate call.
        // Wall 11 (provider-side ordering translation): pre-index the
        // outer component's declared import types by wire name so each
        // HostCallback source can snapshot the FULL provider's
        // function-name list at construction time. Nested-component
        // canon-lowers whose target interface is a subset of the
        // provider consult the snapshot to translate their
        // subset-local `func_slot` back to the FULL provider's
        // dispatch index — see [`extract_iface_func_names`] for the
        // rationale.
        let mut import_ty_by_name: BTreeMap<&str, TypeIdx> = BTreeMap::new();
        for imp in &component.imports {
            if let ExternType::Instance(idx) = imp.ty {
                import_ty_by_name.insert(imp.name.name.as_ref(), idx);
            }
        }
        let by_ref: BTreeMap<String, RefImportSource<'_>> = imports
            .iter()
            .map(|(k, v)| {
                let src = match v {
                    ImportedInstance::Instance { instance } => RefImportSource::Instance(instance),
                    ImportedInstance::HostCallback {
                        provider_id,
                        num_funcs,
                        dispatch,
                        memory,
                    } => {
                        let provider_func_names = import_ty_by_name
                            .get(k.as_str())
                            .map(|idx| extract_iface_func_names(&component, *idx))
                            .unwrap_or_default();
                        RefImportSource::HostCallback {
                            provider_id: *provider_id,
                            num_funcs: *num_funcs,
                            dispatch: alloc::sync::Arc::clone(dispatch),
                            memory: memory.clone(),
                            provider_func_names: alloc::sync::Arc::new(provider_func_names),
                        }
                    }
                };
                (k.clone(), src)
            })
            .collect();
        self.instantiate_with_ref_imports(component, &by_ref, None)
    }

    /// Internal shared entry point used by both the public
    /// [`Self::instantiate_with_imports`] and the recursive nested-
    /// component instantiation loop that materialises
    /// [`ComponentInstance::Instantiate`] entries.
    ///
    /// The recursion never has a caller-owned `ImportedInstance` to
    /// hand in — it satisfies the nested component's imports from
    /// sibling nested instances it already built in the current pass,
    /// which are only ever accessible as `&RuntimeInstance` under a
    /// live `&mut self.nested_instances` borrow. Threading them
    /// through a `BTreeMap<String, &RuntimeInstance>` keeps that
    /// borrow-checker-friendly.
    #[allow(clippy::too_many_lines)]
    fn instantiate_with_ref_imports(
        &mut self,
        component: Arc<Component>,
        imports: &BTreeMap<String, RefImportSource<'_>>,
        parent_ctx: Option<&ParentInstantiationContext<'_>>,
    ) -> Result<RuntimeInstance, RuntimeError> {
        // Match every component-level import against the caller-
        // supplied map. Nested components (definitions) are fine —
        // they're inert `Arc<Component>` payloads until something
        // instantiates them via a component-instance entry.
        Self::validate_ref_imports(&component, imports)?;
        // M12a+M12b+M12c+M12d+M12e-alpha (2026-07-26): four features
        // are retired from the eager refuse-set —
        // `Feature::ErrorContext` (executable via `Canon::ErrorContext*`
        // arms, backed by a per-instance `ErrorContextTable`),
        // `Feature::Future` (tier A resolve-then-read via
        // `Canon::Future*`), `Feature::Stream` (tier A bounded buffered
        // producer-then-consumer via `Canon::Stream*` arms backed by
        // [`StreamTable`]), and `Feature::Async` (async-task minimal via
        // `Canon::TaskReturn` / `Canon::Context*` / `Canon::Backpressure*`
        // arms, plus M12e-alpha's diagnostic-only trampolines for
        // waitables / task.cancel / subtask.* that trap at invocation
        // time with an M12e-beta scheduler pointer). Only threads /
        // shared-threads / legacy values / map-type / fixed-length list
        // remain refused here; ANY canon that still surfaces as
        // `Canon::Deferred(_)` at synthesis time trips the per-canon-
        // lower diagnostic — narrow refusal at the exact op rather than
        // blanket at the feature level. See
        // `docs/holdout-1-async-cm-scoping.md` §M12d-e and
        // `docs/m12e-scheduler-design.md` for what still gates on the
        // scheduler.
        for feature in [
            wasmcm_ir::Feature::Threads,
            wasmcm_ir::Feature::SharedThreads,
            wasmcm_ir::Feature::Values,
            wasmcm_ir::Feature::MapType,
            wasmcm_ir::Feature::FixedLengthList,
        ] {
            if component.features_used.has(feature) {
                return Err(RuntimeError::Unsupported(feature_label(feature).into()));
            }
        }
        // M12e-beta.1: when the `scheduler-fiber` feature is OFF the
        // per-op trampolines for waitable-set.wait / task.cancel /
        // subtask.{cancel,drop} still trap at invocation time (no
        // scheduler is on the stack to consult), so a component that
        // reaches them gets the same clean-refuse UX at first-touch as
        // in M12e-alpha.  We do NOT flip the eager `Feature::Async`
        // refuse back on because doing so would silently regress
        // async-flavoured components that never reach a suspend point
        // (e.g. an `async` lift whose body only touches `task.return`
        // — M12c's tests exercise exactly that shape).  Instead the
        // refuse-set stays narrow and the individual op traps carry
        // the diagnostic-rich pointer at `scheduler-fiber` when it's
        // off. See `docs/m12e-scheduler-design.md` §4-6 for the
        // async-feature-gate discussion.

        let mut modules: Vec<ModuleHandle> = Vec::with_capacity(component.core_modules.len());
        for m in &component.core_modules {
            let handle = self.engine.compile(&m.bytes)?;
            modules.push(handle);
        }

        // M6 → wit-bindgen 0.36+ carryover: mint this instance's owner
        // and build the shared canon-resource registry BEFORE the
        // core-instance materialisation loop. The loop can synthesise
        // trampolines for `Canon::ResourceNew` / `Canon::ResourceDrop`
        // / `Canon::ResourceRep` core-func imports (wit-bindgen 0.36+
        // emits these as guest core-func imports rather than routing
        // through a host driver), and each trampoline captures an
        // `Arc` clone of the registry. See [`CanonResourceRegistry`]
        // for the lock-discipline rationale.
        let owner = self.mint_instance_owner();
        let (initial_tables, initial_type_idx_to_id) =
            build_resource_id_index(&component, owner, parent_ctx);
        // Refuse wire-level nonsense: every `Canon::Resource*` entry
        // must name a resource type this component knows about. This
        // check used to run alongside the tables' construction later
        // in the flow; running it here means the trampolines
        // synthesised by the core-instance loop can trust that every
        // `Canon::Resource*` ordinal they touch resolves.
        //
        // Wall 12: `Canon::ResourceDrop` accepts either a *defined* or
        // an *imported* resource type — the guest may drop a handle
        // to any resource it holds, including host-imported ones
        // (wit-bindgen 0.36+ emits `resource.drop T` on aliased
        // imports). `Canon::ResourceNew` and `Canon::ResourceRep`
        // stay tighter: the CM spec restricts them to *defined*
        // resource types (the guest can only mint / peek reps for
        // resources it owns the identity of).
        for canon in &component.canon {
            let (target, require_defined) = match canon {
                Canon::ResourceNew(t) | Canon::ResourceRep(t) => (*t, true),
                Canon::ResourceDrop(t) => (*t, false),
                _ => continue,
            };
            let known = initial_type_idx_to_id.contains_key(&target.0);
            if !known {
                return Err(RuntimeError::UnknownResourceType { type_idx: target });
            }
            if require_defined {
                let is_defined = matches!(
                    resolve_resource_slot(&component, target),
                    Some(ResourceSlot::Defined(_))
                );
                if !is_defined {
                    return Err(RuntimeError::UnknownResourceType { type_idx: target });
                }
            }
        }
        // Session-14 (m12c follow-up, Option 2): the per-instance
        // TypeIdx → ResourceId map is now owned by this
        // RuntimeInstance via [`InstanceResources`] — no longer
        // merged into the shared registry. This isolates outer and
        // nested TypeIdx spaces structurally, so a shim TypeIdx that
        // numerically collides with an outer TypeIdx can no longer
        // silently overwrite the outer's mapping (the sharpness
        // documented at commit 55ac6fc). Tables still share via the
        // merge below when parent-sharing is active.
        let type_idx_to_id: Arc<BTreeMap<u32, ResourceId>> =
            Arc::new(initial_type_idx_to_id);
        // §16.9.1: enumerate the resource types this component imports
        // `[resource-rep]T` for — the wit-bindgen 0.44+ dialect where
        // the wire is the opaque handle-index the guest re-hands to
        // `resource.rep` to reach the rep pointer. Used by
        // `synthesize_resource_new_trampoline` and by `wire_of` to
        // pick the wire convention. See
        // [`InstanceResources::types_with_rep_import`] for the two-
        // dialect story.
        let mut types_with_rep_import: BTreeSet<ResourceId> = BTreeSet::new();
        for canon in &component.canon {
            if let Canon::ResourceRep(target) = canon {
                if let Some(id) = type_idx_to_id.get(&target.0).copied() {
                    types_with_rep_import.insert(id);
                }
            }
        }
        let types_with_rep_import = Arc::new(types_with_rep_import);
        let registry: SharedResourceRegistry = if let Some(parent) = parent_ctx {
            // Session-13 fix (path #1, still load-bearing): share
            // the outer's registry with this nested instance so a
            // wit-bindgen 0.60 shim's host-facing method call
            // resolves its (locally-typed) `borrow<view-session>`
            // self-arg to the outer's ResourceId (via this nested's
            // own `type_idx_to_id`, seeded from
            // [`ParentInstantiationContext`]) and finds the entry
            // the outer's guest core wrote there through
            // `resource.new`.
            //
            // Merge any new table shells this nested built into the
            // shared registry. `or_insert` keeps the outer's version
            // when both sides address the same `ResourceId`, which
            // is the shim/outer overlap for the driving case.
            {
                let mut reg = parent.resources.lock();
                for (id, table) in initial_tables {
                    reg.tables.entry(id).or_insert(table);
                }
            }
            Arc::clone(&parent.resources)
        } else {
            Arc::new(nospin::Mutex::new(CanonResourceRegistry {
                tables: initial_tables,
                owner,
                error_contexts: ErrorContextTable::new(),
                futures: FutureTable::default(),
                waitable_sets: WaitableSetTable::default(),
                streams: StreamTable::default(),
            }))
        };
        let resources = InstanceResources {
            registry,
            // nm3 (F2 landing): fresh per-instance observer map. Kept
            // separate from a parent's registry (which composes across
            // wac-plug siblings) because a "guest dropped an imported
            // resource" observer is semantically owned by the
            // registrant — a nested instance's host driver has its own
            // observer table and should not receive notifications for
            // an outer's drops or vice versa.
            imported_drop_observers: Arc::new(nospin::Mutex::new(BTreeMap::new())),
            owner,
            type_idx_to_id,
            types_with_rep_import,
        };

        let mut core_instances: Vec<RuntimeCoreInstance> =
            Vec::with_capacity(component.core_instances.len());
        // Track pending canon-lowered core funcs so an
        // `Origin::Canon(_)` core-func alias can synthesize a
        // callback-backed [`FuncHandle`] on demand. Populated lazily
        // — the map only grows when a canon-lower target is actually
        // referenced by a core-instance's inline export or an
        // instantiate-arg. See `resolve_core_func` for how the map is
        // consulted.
        let mut synthesized_canon_lower_cache: BTreeMap<u32, FuncHandle> = BTreeMap::new();

        // Reactor init: functions we detect as
        // wasm-component-ld start-shim invocation targets. They're
        // captured during the core-instance loop and invoked at the
        // end of instantiate, once every host-callback trampoline is
        // wired, so a Suspending WASI import their ctors reach can
        // yield through this call's Promising frame. See
        // `detect_wasi_reactor_start_shim`. Kept in wire order so a
        // multi-module reactor component's inits fire in the same
        // sequence `WebAssembly.instantiate` would have used.
        let mut deferred_reactor_init: alloc::vec::Vec<FuncHandle> =
            alloc::vec::Vec::new();

        for (ci_idx, ci) in component.core_instances.iter().enumerate() {
            match ci {
                CoreInstance::Instantiate { module, args } => {
                    let module_handle = *modules.get(module.0 as usize).ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "core-instance references a module index outside the module space"
                                .into(),
                        )
                    })?;
                    let inst = if args.is_empty() {
                        let no_imports: [ExternImport; 0] = [];
                        self.engine.instantiate(module_handle, &no_imports)?
                    } else {
                        // Group args by their `name` — each arg
                        // supplies items under a module namespace, and
                        // the target module's import list uses that
                        // (module_ns, name) pair to name the item.
                        let mut ns_to_source: BTreeMap<&str, &RuntimeCoreInstance> =
                            BTreeMap::new();
                        for arg in args {
                            let ns = component.strings.get(arg.name).ok_or_else(|| {
                                RuntimeError::Unsupported(alloc::format!(
                                    "core-instance #{ci_idx} arg names an interned string \
                                     missing from the string table",
                                ))
                            })?;
                            let src =
                                core_instances.get(arg.instance.0 as usize).ok_or_else(|| {
                                    RuntimeError::Unsupported(alloc::format!(
                                        "core-instance #{ci_idx} arg refers to core-instance \
                                         #{src} which was not yet materialised (wire-order \
                                         violation)",
                                        src = arg.instance.0,
                                    ))
                                })?;
                            if ns_to_source.insert(ns, src).is_some() {
                                return Err(RuntimeError::Unsupported(alloc::format!(
                                    "core-instance #{ci_idx} declares two args under the same \
                                     module namespace '{ns}'"
                                )));
                            }
                        }
                        // Walk the target module's declared imports
                        // and satisfy each one from the appropriate
                        // arg's source instance. Each import is bound
                        // by-handle via `ExternBinding::{CoreFunc,
                        // Memory, Table, Global}` — no host callbacks
                        // involved; the engine wires them directly.
                        //
                        // Task-67: introspect the module's declared
                        // imports off the raw bytes rather than calling
                        // `self.engine.module_imports(module_handle)`.
                        // WIT-native lanes' `host-module-import-at`
                        // returns a header-only descriptor (no
                        // payload) and the runtime-guest decoder skips
                        // those rows, so the engine hook silently
                        // returned an empty list on Node / JVM
                        // WIT-native — the runtime would then hand
                        // `engine.instantiate` zero bindings for a 3-
                        // import module and the host would `LinkError`
                        // (Node harness receipt:
                        // `NODE_LANE_WASMCM_RUNTIME_EMPTY_IMPORTS_FRAME_GAP`).
                        // Parsing the module ourselves (via the same
                        // wasmparser wasmcm-parser uses) is engine-
                        // independent and matches what the direct
                        // native lane (WasmtimeCoreEngine) already
                        // reports. See `parse_core_module_imports`
                        // doc-block.
                        let core_module_bytes: &[u8] = &component
                            .core_modules
                            .get(module.0 as usize)
                            .ok_or_else(|| {
                                RuntimeError::Unsupported(alloc::format!(
                                    "core-instance #{ci_idx} instantiate: target module \
                                     idx {mi} is outside the module space during \
                                     ext-import walk",
                                    mi = module.0,
                                ))
                            })?
                            .bytes;
                        let module_imports = parse_core_module_imports(core_module_bytes)?;
                        let mut ext_imports: Vec<ExternImport> =
                            Vec::with_capacity(module_imports.len());
                        for (key, ext_ty) in &module_imports {
                            let src = ns_to_source.get(key.module.as_str()).ok_or_else(|| {
                                RuntimeError::Unsupported(alloc::format!(
                                    "core-instance #{ci_idx} instantiate: import ({module} :: \
                                     {name}) has no matching (with \"{module}\" ...) arg",
                                    module = key.module,
                                    name = key.name,
                                ))
                            })?;
                            let binding = extern_binding_from_source(src, &key.name, ext_ty, key)?;
                            // Bag-of-exports validation + diagnostic
                            // dump: verify the picked CoreFunc handle's
                            // stored FuncType matches the module's
                            // declared import type BEFORE shipping to
                            // the engine.  On mismatch, dump the whole
                            // `inline.funcs` map so the operator can
                            // read off which name in the bag holds the
                            // shape the import expected (identifies
                            // off-by-one / permutation between the
                            // component's IR encoding and the target
                            // module's import wire).
                            if let ExternBinding::CoreFunc(fh) = &binding {
                                if let wasmcm_host_api::ExternalType::Func(expected) = ext_ty {
                                    let actual = self.engine.func_type_of(*fh);
                                    // Same sentinel-skip as the sibling
                                    // validation site around line 2970:
                                    // engines whose introspection cannot
                                    // see a core-func's signature return
                                    // `FuncType { params: [], results: [] }`
                                    // from [`HostEngine::func_type_of`]
                                    // (documented on the trait method).
                                    // The runtime-guest engine on JS
                                    // hosts hits this whenever
                                    // `WebAssembly.Function.type()` is
                                    // unavailable (production Node,
                                    // Safari, Firefox); we cannot tell
                                    // that sentinel from a genuine
                                    // `() -> ()` handle, so the pre-
                                    // check has nothing reliable to
                                    // test — skip. The downstream
                                    // engine's linker still raises
                                    // `unlinkable` on a real mismatch
                                    // (with a less specific message).
                                    let actual_is_unknown =
                                        actual.params.is_empty() && actual.results.is_empty();
                                    if !actual_is_unknown && &actual != expected {
                                        let bag_dump = match src {
                                            RuntimeCoreInstance::Inline(inline) => {
                                                let mut rows: alloc::vec::Vec<alloc::string::String> =
                                                    alloc::vec::Vec::new();
                                                for (nm, h) in &inline.funcs {
                                                    let ft = self.engine.func_type_of(*h);
                                                    let origin = inline
                                                        .func_origins
                                                        .get(nm)
                                                        .cloned()
                                                        .unwrap_or_else(|| {
                                                            "<no origin captured>".into()
                                                        });
                                                    rows.push(alloc::format!(
                                                        "\n    '{}' -> {ft:?}  from {origin}",
                                                        nm
                                                    ));
                                                }
                                                rows.sort();
                                                let joined: alloc::string::String =
                                                    rows.into_iter().collect();
                                                alloc::format!("Inline funcs bag:{joined}")
                                            }
                                            RuntimeCoreInstance::Engine(_) => {
                                                alloc::string::String::from(
                                                    "source is Engine — bag dump not applicable"
                                                )
                                            }
                                        };
                                        // Also dump the target module's
                                        // full import list — pairs with
                                        // the bag dump so name-vs-position
                                        // skew reads off directly.  Order
                                        // is the module's wire order, so
                                        // (import #N ↔ bag['name']) is a
                                        // simple visual match.
                                        let mut mod_rows: alloc::vec::Vec<alloc::string::String> =
                                            alloc::vec::Vec::new();
                                        for (mkey, mty) in &module_imports {
                                            mod_rows.push(alloc::format!(
                                                "\n    #{i} ('{m}'::'{n}') -> {t:?}",
                                                i = mod_rows.len(),
                                                m = mkey.module,
                                                n = mkey.name,
                                                t = mty,
                                            ));
                                        }
                                        let module_dump: alloc::string::String =
                                            mod_rows.into_iter().collect();
                                        // Dump the entire canon space so
                                        // canon ordinals named in the
                                        // per-name origin annotations
                                        // resolve to concrete
                                        // `Canon::Lower { func, opts }` /
                                        // `TaskReturn { result, opts }` /
                                        // etc. records here.  Bounded by
                                        // component.canon.len() — small
                                        // for real components (< 60 on
                                        // adapter-wasm-cm).
                                        let mut canon_rows: alloc::vec::Vec<alloc::string::String> =
                                            alloc::vec::Vec::new();
                                        for (i, canon) in component.canon.iter().enumerate() {
                                            canon_rows.push(alloc::format!(
                                                "\n    #{i} -> {canon:?}"
                                            ));
                                        }
                                        let canon_dump: alloc::string::String =
                                            canon_rows.into_iter().collect();
                                        // Dump component.types_by_idx —
                                        // each TypeIdx's origin + chased
                                        // TypeDef body — so canons
                                        // referencing TypeIdx (e.g.
                                        // `TaskReturn { result: Some(Ref
                                        // (TypeIdx(N))) }`) resolve to
                                        // concrete DefValType records the
                                        // operator can hand-flatten
                                        // against CanonicalABI.
                                        let mut ty_rows: alloc::vec::Vec<alloc::string::String> =
                                            alloc::vec::Vec::new();
                                        for (i, resolved) in component.types_by_idx.iter().enumerate() {
                                            let chased = resolve_type_def_alias_ref(
                                                &component,
                                                wasmcm_ir::TypeIdx(i as u32),
                                            );
                                            match chased {
                                                Some(td) => ty_rows.push(alloc::format!(
                                                    "\n    #{i} origin={o:?} -> {td:?}",
                                                    o = resolved.origin,
                                                )),
                                                None => ty_rows.push(alloc::format!(
                                                    "\n    #{i} origin={o:?} -> <unresolvable>",
                                                    o = resolved.origin,
                                                )),
                                            }
                                        }
                                        let types_dump: alloc::string::String =
                                            ty_rows.into_iter().collect();
                                        // Alias table — resolves
                                        // `origin=Alias(N)` refs to
                                        // concrete Alias variants (needed
                                        // when the resolver returns
                                        // `<unresolvable>` for
                                        // InstanceExport aliases).
                                        let mut alias_rows: alloc::vec::Vec<alloc::string::String> =
                                            alloc::vec::Vec::new();
                                        for (i, alias) in component.aliases.iter().enumerate() {
                                            alias_rows.push(alloc::format!(
                                                "\n    #{i} -> {alias:?}"
                                            ));
                                        }
                                        let aliases_dump: alloc::string::String =
                                            alias_rows.into_iter().collect();
                                        // Direct flatten call for every
                                        // TypeIdx — reveals which type's
                                        // structural flatten is producing
                                        // more slots than wit-bindgen
                                        // expects.  This turned the
                                        // Endive M12c-adjacent smoke's
                                        // off-by-one from "somewhere in
                                        // the flatten walker" into
                                        // "TypeIdx(20)'s alias-projected
                                        // resource body flattens to 5
                                        // slots when it should be 1".
                                        let mut flat_rows: alloc::vec::Vec<alloc::string::String> =
                                            alloc::vec::Vec::new();
                                        for i in 0..component.types_by_idx.len() {
                                            let idx = wasmcm_ir::TypeIdx(i as u32);
                                            let vt = wasmcm_ir::ValType::Ref(idx);
                                            match marshal::flatten_vt_local(&component, None, &vt) {
                                                Ok(f) => flat_rows.push(alloc::format!(
                                                    "\n    #{i}.flat = {f:?} ({} slot(s))",
                                                    f.len(),
                                                )),
                                                Err(e) => flat_rows.push(alloc::format!(
                                                    "\n    #{i}.flat = <err: {e}>",
                                                )),
                                            }
                                        }
                                        let flats_dump: alloc::string::String =
                                            flat_rows.into_iter().collect();
                                        return Err(RuntimeError::Unsupported(alloc::format!(
                                            "core-instance #{ci_idx} import #{iidx} \
                                             ({module}::{name}): declared FuncType {expected:?} \
                                             but the bag-of-exports source picked a CoreFunc \
                                             handle whose stored FuncType is {actual:?}. \
                                             {bag_dump}\nModule imports (target):{module_dump}\n\
                                             Canon space:{canon_dump}\nTypes:{types_dump}\n\
                                             Aliases:{aliases_dump}\nFlats:{flats_dump}",
                                            iidx = ext_imports.len(),
                                            module = key.module,
                                            name = key.name,
                                        )));
                                    }
                                }
                            }
                            ext_imports.push(ExternImport {
                                key: key.clone(),
                                binding,
                            });
                        }

                        // Reactor init shim intercept — if this
                        // core-module IS the wasm-component-ld
                        // start-shim (one func import, no exports,
                        // wasm `(start 0)`), skip its instantiation
                        // entirely: `WebAssembly.instantiate` would
                        // eagerly fire the start section without a
                        // `WebAssembly.promising` frame around it,
                        // trapping any Suspending WASI import a
                        // downstream ctor reaches. Instead capture
                        // the import-bound FuncHandle (the
                        // `_initialize` target the shim would have
                        // called) and invoke it at the end of
                        // instantiate via `engine.call`, which
                        // routes through the host's Promising-
                        // wrapped export path.
                        if let Some(_start_idx) =
                            detect_wasi_reactor_start_shim(core_module_bytes)
                        {
                            // Shim shape guarantees exactly one func
                            // import — [0] is the start-target
                            // binding. Anything else is a bug in the
                            // detector or a caller shape change.
                            let target = match ext_imports.first().map(|e| &e.binding) {
                                Some(ExternBinding::CoreFunc(h)) => *h,
                                other => {
                                    return Err(RuntimeError::Unsupported(alloc::format!(
                                        "core-instance #{ci_idx} matched reactor start-shim \
                                         shape but binding [0] is not CoreFunc: {other:?}"
                                    )));
                                }
                            };
                            deferred_reactor_init.push(target);
                            // Placeholder core-instance so index
                            // numbering stays stable. The shim
                            // publishes no exports, so an empty
                            // Inline bag suffices — any downstream
                            // resolve_core_* against it would fail
                            // with MissingExport, but the shim is a
                            // pure driver and nothing references
                            // it.
                            core_instances.push(RuntimeCoreInstance::Inline(
                                InlineCoreInstance::default(),
                            ));
                            continue;
                        }

                        self.engine.instantiate(module_handle, &ext_imports)?
                    };
                    core_instances.push(RuntimeCoreInstance::Engine(inst));
                }
                CoreInstance::InlineExports(items) => {
                    // Bag-of-exports: no engine-side instance is
                    // created. Each inline export names a SortIdx that
                    // points into one of the component's sort-specific
                    // resolution tables; we walk it back to a concrete
                    // handle right here so `resolve_core_*` doesn't
                    // have to know whether the answer came from an
                    // engine call or a pre-computed map.
                    let mut inline = InlineCoreInstance::default();
                    for item in items {
                        let name = component.strings.get(item.name).ok_or_else(|| {
                            RuntimeError::Unsupported(alloc::format!(
                                "core-instance #{ci_idx} inline export names an interned \
                                 string missing from the string table",
                            ))
                        })?;
                        match item.target {
                            SortIdx::CoreFunc(cfx) => {
                                // Capture the SortIdx origin classification
                                // BEFORE synthesis so the failure diagnostic
                                // can name which canon-lower ordinal / alias
                                // produced this bag entry.  Cheap read of
                                // `component.core_funcs[cfx]`; no synthesis
                                // side-effects.
                                let origin_desc: alloc::string::String =
                                    match component.core_funcs.get(cfx.0 as usize) {
                                        Some(entry) => match entry.origin {
                                            Origin::Alias(a) => alloc::format!(
                                                "CoreFunc({cfx:?}) Alias(#{a})"
                                            ),
                                            Origin::Canon(c) => alloc::format!(
                                                "CoreFunc({cfx:?}) Canon(#{c})"
                                            ),
                                            other => alloc::format!(
                                                "CoreFunc({cfx:?}) origin={other:?}"
                                            ),
                                        },
                                        None => alloc::format!(
                                            "CoreFunc({cfx:?}) <oob>"
                                        ),
                                    };
                                let handle = self.resolve_core_func_with_synth(
                                    &component,
                                    cfx,
                                    &core_instances,
                                    &mut synthesized_canon_lower_cache,
                                    imports,
                                    &resources,
                                )?;
                                // Diagnostic: detect silent overwrite —
                                // two InlineExports items with the same
                                // name resolving to CoreFuncs of
                                // different types.  "Two canon ops
                                // share the same export name" bug shape.
                                if let Some(prev) = inline.funcs.get(name) {
                                    let prev_ty = self.engine.func_type_of(*prev);
                                    let new_ty = self.engine.func_type_of(handle);
                                    if prev_ty != new_ty {
                                        return Err(RuntimeError::Unsupported(alloc::format!(
                                            "core-instance #{ci_idx} inline export '{name}' \
                                             (SortIdx::CoreFunc({cfx:?})) would OVERWRITE a \
                                             previously-stored handle for the same name — \
                                             previously {prev_ty:?}, would become {new_ty:?}. \
                                             Two InlineExports items share the same name; the \
                                             component IR carries conflicting bag-of-exports \
                                             items."
                                        )));
                                    }
                                }
                                inline.funcs.insert(name.into(), handle);
                                inline.func_origins.insert(name.into(), origin_desc);
                            }
                            SortIdx::CoreMem(cmx) => {
                                let handle =
                                    self.resolve_core_mem(&component, cmx, &core_instances)?;
                                inline.mems.insert(name.into(), handle);
                            }
                            SortIdx::CoreTable(ctx) => {
                                let handle =
                                    self.resolve_core_table(&component, ctx, &core_instances)?;
                                inline.tables.insert(name.into(), handle);
                            }
                            SortIdx::CoreGlobal(cgx) => {
                                let handle =
                                    self.resolve_core_global(&component, cgx, &core_instances)?;
                                inline.globals.insert(name.into(), handle);
                            }
                            other => {
                                return Err(RuntimeError::Unsupported(alloc::format!(
                                    "core-instance #{ci_idx} inline export '{name}' targets a \
                                     non-core sort {other:?} — bag-of-exports may only re-project \
                                     core items"
                                )));
                            }
                        }
                    }
                    core_instances.push(RuntimeCoreInstance::Inline(inline));
                }
            }
        }

        // M7: materialise nested-component instances in wire order.
        // Each entry either instantiates one of `component.components`
        // (potentially satisfying its imports from *earlier*
        // nested-instance results) or is an as-yet-unsupported
        // InlineExports bag-of-exports.
        let mut nested_instances: Vec<RuntimeInstance> =
            Vec::with_capacity(component.component_instances.len());
        for (ci_idx, ci_entry) in component.component_instances.iter().enumerate() {
            match ci_entry {
                ComponentInstance::Instantiate {
                    component: nested_c_idx,
                    args,
                } => {
                    let nested_component = component
                        .components
                        .get(nested_c_idx.0 as usize)
                        .ok_or_else(|| {
                            RuntimeError::Unsupported(alloc::format!(
                                "component-instance #{ci_idx} references component index \
                                 #{cix} which is outside the nested-component space",
                                cix = nested_c_idx.0,
                            ))
                        })?
                        .clone();
                    // Build the sub-imports map: for each arg, follow
                    // the outer's index-space entry back to the source
                    // sibling nested instance (Origin::Alias into a
                    // sibling nested-component instance) OR to a
                    // canon-lift-arg direct FuncHandle (Origin::Canon
                    // — wit-bindgen 0.36's shim-component pattern
                    // passes canon-lifted outer funcs as instantiation
                    // args, Wall 5 + Wall 11 closes the callable wire).
                    //
                    // Wall 11: pre-resolve every canon-lift-arg's
                    // core-func handle here (where we hold `&mut self`
                    // and the outer's core-instances) so the free
                    // arg-resolver can produce
                    // [`RefImportSource::Func`] without needing engine
                    // access. Falls back to the stub HostCallback if
                    // the core-func target cannot be resolved — that
                    // keeps the M4 Wall-5 fixture (whose CoreFuncIdx
                    // deliberately doesn't materialise) working.
                    // Stage-1 diagnostic uplift (wall follow-up):
                    // the fourth tuple element carries the swallowed
                    // resolve_canon_opts error message when
                    // opts_resolved is None, so the pre-Wall-11
                    // diagnostic at call_export time can surface WHY
                    // the resolution failed instead of only reporting
                    // that it did.
                    let mut canon_lift_arg_handles: BTreeMap<
                        u32,
                        (
                            FuncHandle,
                            FuncType,
                            Option<ResolvedCanonOpts>,
                            Option<alloc::string::String>,
                        ),
                    > = BTreeMap::new();
                    for arg in args {
                        let SortIdx::Func(func_idx) = arg.target else {
                            continue;
                        };
                        let Some(f_entry) = component.funcs.get(func_idx.0 as usize) else {
                            continue;
                        };
                        let Origin::Canon(canon_ordinal) = f_entry.origin else {
                            continue;
                        };
                        if canon_lift_arg_handles.contains_key(&canon_ordinal) {
                            continue;
                        }
                        let Some(canon_entry) = component.canon.get(canon_ordinal as usize) else {
                            continue;
                        };
                        let Canon::Lift { core_func, ty, opts } = canon_entry else {
                            continue;
                        };
                        let Ok(handle) =
                            self.resolve_core_func(&component, *core_func, &core_instances)
                        else {
                            continue;
                        };
                        let Some(func_ty) =
                            resolve_type_def(&component, *ty).and_then(|td| match td {
                                TypeDef::Func(f) => Some(f.clone()),
                                _ => None,
                            })
                        else {
                            continue;
                        };
                        // Wall 11 (call_export routing): resolve the
                        // canon-lift's opts so a downstream shim binding
                        // can wire a full [`LocalBinding`] view against
                        // the same memory/realloc/string-encoding the
                        // outer declared.
                        //
                        // Go through the shared `resolve_canon_opts`
                        // helper — its bind-time check now correctly
                        // splits memory-vs-realloc requirements (see
                        // `func_params_need_realloc`) so read-only
                        // lifts like wit-bindgen's `() -> string`
                        // shape (`(memory M) string-encoding=E
                        // (post-return N)` with NO realloc) resolve
                        // cleanly instead of tripping the pre-cleanup
                        // "requires both (memory) and (realloc)"
                        // blanket refusal.
                        //
                        // Any resolve failure (bogus core-mem/func
                        // index, or a genuine memory-mode-without-
                        // required-opt signature) downgrades to `None`
                        // — the same conservative fallback the M4
                        // Wall-5 fixture-shape test relies on to keep
                        // the trapping HostCallback stub path open.
                        let opts_resolved_res = self.resolve_canon_opts(
                            &component,
                            opts,
                            &core_instances,
                            &func_ty,
                            &component,
                        );
                        let (opts_resolved, opts_err) = match opts_resolved_res {
                            Ok(o) => (Some(o), None),
                            Err(e) => (None, Some(alloc::format!("{e:?}"))),
                        };
                        canon_lift_arg_handles.insert(
                            canon_ordinal,
                            (handle, func_ty, opts_resolved, opts_err),
                        );
                    }
                    let mut sub_imports: BTreeMap<String, RefImportSource<'_>> = BTreeMap::new();
                    for arg in args {
                        let source = resolve_component_arg_source(
                            &component,
                            arg.target,
                            &nested_instances,
                            imports,
                            &canon_lift_arg_handles,
                        )?;
                        sub_imports.insert(arg.name.name.to_string(), source);
                    }
                    // Session-13 fix (path #1): bundle the outer's
                    // shared registry + the shim's type-import
                    // bindings into a [`ParentInstantiationContext`]
                    // so `build_resource_id_index` inside the nested
                    // instantiate can adopt the outer's `ResourceId`
                    // for any shim-imported resource type the outer
                    // satisfied with an outer-side TypeIdx.
                    let mut type_import_bindings: BTreeMap<String, TypeIdx> = BTreeMap::new();
                    for (name, src) in &sub_imports {
                        if let RefImportSource::Type { type_idx, .. } = src {
                            type_import_bindings.insert(name.clone(), *type_idx);
                        }
                    }
                    // Session-14: the outer's map is `Arc`-shared and
                    // immutable after build, so a cheap `Arc::clone`
                    // replaces the pre-Session-14 snapshot-under-lock.
                    let outer_type_idx_to_id_snapshot =
                        Arc::clone(&resources.type_idx_to_id);
                    let parent_ctx = ParentInstantiationContext {
                        resources: Arc::clone(&resources.registry),
                        type_import_bindings,
                        outer_type_idx_to_id: outer_type_idx_to_id_snapshot,
                        nested_component_marker: core::marker::PhantomData,
                    };
                    let nested_inst = self.instantiate_with_ref_imports(
                        nested_component,
                        &sub_imports,
                        Some(&parent_ctx),
                    )?;
                    nested_instances.push(nested_inst);
                }
                ComponentInstance::InlineExports(_) => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "component-instance #{ci_idx}: InlineExports (bag-of-exports) form is \
                         not supported at M7 (nested-component composition only wires the \
                         Instantiate form today)",
                    )));
                }
            }
        }

        let mut exports: BTreeMap<String, ExportBinding> = BTreeMap::new();
        for export in &component.exports {
            if let Some((name, binding)) = self.try_bind_export(
                &component,
                export,
                &core_instances,
                &nested_instances,
                imports,
            )? {
                exports.insert(name, binding);
            }
        }

        // M6: dtor resolution runs AFTER core-instance materialisation
        // because dtor bodies live inside those core instances. The
        // owner + shared resource registry itself is already built (see
        // the block above `core_instances`); here we just collect the
        // `resource_dtors` map that `drop_resource` consults on the
        // `&mut self` path.
        //
        // Walk `types_by_idx` (not `component.types`) so a resource re-
        // projected through an export (introducing a fresh typeidx slot
        // pointing back at the original definition) shares the same
        // `ResourceId`. See `resolve_type_def` for the general policy.
        let mut dtor_core_funcs: BTreeMap<ResourceId, CoreFuncIdx> = BTreeMap::new();
        let type_space_len = component.types_by_idx.len();
        for i in 0..type_space_len {
            #[allow(clippy::cast_possible_truncation)]
            let ty_idx = TypeIdx(i as u32);
            if let Some(TypeDef::Resource(ResourceType::Defined(dr))) =
                resolve_type_def(&component, ty_idx)
            {
                if let Some(dtor_idx) = dr.dtor {
                    // Multiple re-projections of the same resource
                    // definition all name the same `ResourceId`, so
                    // the first insert wins — subsequent iterations
                    // see an already-populated entry.
                    dtor_core_funcs.entry(dr.id).or_insert(dtor_idx);
                }
            }
        }

        // Resolve every cached dtor CoreFuncIdx into a runtime
        // `FuncHandle` against the just-instantiated core instances.
        // Missing / mal-aliased dtors surface via `resolve_core_func`
        // with the same diagnostic surface as any other canon-opt
        // core-func alias.
        let mut resource_dtors: BTreeMap<ResourceId, FuncHandle> = BTreeMap::new();
        for (rid, dtor_idx) in dtor_core_funcs {
            let handle = self.resolve_core_func(&component, dtor_idx, &core_instances)?;
            resource_dtors.insert(rid, handle);
        }

        // M7: remember the import satisfaction rows so a later
        // introspection call (or a future cross-component call path)
        // can inspect what the caller supplied. We store *names* +
        // *sources* — the mutable borrow on `Instance`-backed source
        // instances does not outlive `instantiate_with_imports`, but
        // the Wall 2 `HostCallback` payload IS retained (Arc-cloned)
        // so the eventual canon-lower ⇒ callback dispatch has the
        // closure to hand.
        let mut import_satisfactions: Vec<ImportSatisfaction> = Vec::new();
        for imp in &component.imports {
            let name = imp.name.name.to_string();
            let source = match imports.get(&name) {
                Some(RefImportSource::Instance(_)) => ImportSource::Instance,
                Some(RefImportSource::HostCallback {
                    provider_id,
                    num_funcs,
                    dispatch,
                    memory,
                    ..
                }) => ImportSource::HostCallback {
                    provider_id: *provider_id,
                    num_funcs: *num_funcs,
                    dispatch: alloc::sync::Arc::clone(dispatch),
                    memory: memory.clone(),
                },
                Some(RefImportSource::Type { type_idx, .. }) => ImportSource::Type(*type_idx),
                Some(RefImportSource::Func { handle, .. }) => ImportSource::Func(*handle),
                None => {
                    // Extern-type imports (identity-only per Wall 7a) are
                    // now allowed to omit a caller-supplied source —
                    // `validate_ref_imports` skips the UnsatisfiedImport
                    // gate for them so downstream harnesses that build
                    // HostCallbacks only from caller-supplied bindings
                    // (the runtime-guest at
                    // `crates/wasmcm-runtime-guest/src/exports.rs` is the
                    // primary one) do not need to synthesize stubs.
                    // Reflect that here by recording the type identity
                    // straight from the import's declared TypeBound —
                    // the same `ImportSource::Type(TypeIdx)` shape the
                    // nested-component (Wall 7a) route already produces.
                    match &imp.ty {
                        ExternType::Type(TypeBound::Eq(type_idx)) => {
                            ImportSource::Type(*type_idx)
                        }
                        ExternType::Type(TypeBound::SubResource) => {
                            // SubResource has no ordinal; use TypeIdx(0)
                            // as a placeholder — reachable only if a
                            // future emitter path emits SubResource type
                            // imports (wit-js-bindgen's runtime-guest
                            // role does not today).
                            ImportSource::Type(TypeIdx(0))
                        }
                        _ => {
                            // Any other missing entry is still a walk /
                            // validation drift bug — surface the clean
                            // internal diagnostic rather than proceed.
                            return Err(RuntimeError::UnsatisfiedImport { name });
                        }
                    }
                }
            };
            import_satisfactions.push(ImportSatisfaction {
                name,
                ty: imp.ty.clone(),
                source,
            });
        }

        // Reactor init pass: with every host-callback trampoline
        // now minted (create_host_func_* arms above) and every
        // import satisfaction recorded, invoke each deferred
        // reactor-init target. `engine.call` on the WIT-native lane
        // routes through the host's Promising-wrapped export
        // invocation path (see the JS loader's
        // `hostInstanceExportFunc` → `WebAssembly.promising`
        // wrapping under JSPI), so a Suspending WASI import a
        // downstream C++ ctor reaches has a boundary to yield to.
        // This is the actual point where opencv's
        // `CV_IO_MAX_IMAGE_WIDTH = getConfigurationParameterSizeT(...)`
        // initializer finally runs to completion. See
        // `detect_wasi_reactor_start_shim` for the pattern that
        // populated `deferred_reactor_init` during the core-
        // instance loop, and `docs/reactor-init.md` in
        // opencv-wasm for the two-repo diagnostic trail that led
        // to this fix.
        for init_func in &deferred_reactor_init {
            self.engine.call(*init_func, &[])?;
        }

        let adapter_generated_count = exports
            .values()
            .filter(|b| {
                matches!(
                    &b.kind,
                    ExportBindingKind::Local(l)
                        if matches!(l.adapter, GeneratedAdapter::Compiled { .. })
                )
            })
            .count();

        Ok(RuntimeInstance {
            component,
            modules,
            core_instances,
            exports,
            post_return_debt: None,
            post_return_invocation_count: 0,
            owner,
            resources,
            resource_dtors,
            import_satisfactions,
            nested_instances,
            adapter_generated_count,
            adapter_available_call_count: 0,
            adapter_used_count: 0,
            adapter_bypassed_by_plan_count: 0,
            wake_sink: None,
            // Tier-B / M12e-alpha: fresh wake queue per instance.
            // Shared across the async lift + callback loop lifetime
            // via `Arc`; drained in `call_export_async_core` on
            // WAIT/POLL return codes.
            wake_queue: Arc::new(nospin::Mutex::new(BTreeMap::new())),
            // ADR-015 INV-1: hand the child a clone of the runtime-
            // scoped guard so its `call_export_core` shares the same
            // active-owner set. Nested composition entries reach the
            // same set via [`Self::instantiate_with_ref_imports`]
            // recursing here — every RuntimeInstance the runtime ever
            // produces sees the same call-stack view.
            reentrancy: self.reentrancy.clone(),
            // §15.7 (option A): every instance in this runtime shares
            // the same async-task table Arc. Nested instances reach it
            // via the same clone when this fn recurses (§2942).
            async_task: Arc::clone(&self.async_task),
        })
    }

    /// Validate every entry in `component.imports` has a matching
    /// entry in the caller-supplied map, and (for
    /// [`RefImportSource::Instance`] slots) that the supplied
    /// instance actually exports something under the same wire name.
    ///
    /// For [`RefImportSource::HostCallback`] slots (Wall 2) the
    /// runtime accepts both func-typed and instance-typed component
    /// imports — the callback dispatcher advertises `num_funcs` at
    /// bind time and the runtime does not otherwise introspect the
    /// interface's shape at validation time.
    ///
    /// For [`RefImportSource::Type`] slots (Wall 7a) the runtime
    /// accepts type-typed imports — the supplied `TypeIdx` is
    /// bounds-checked against the enclosing component's type space
    /// but no subtype check against the declared [`TypeBound`] is
    /// performed at this wall (identity-only). Any other extern-type
    /// on the Type source (Func / Instance / …) is refused because
    /// the runtime has no way to conjure a callable func / instance
    /// out of a bare type reference.
    ///
    /// Every other extern-type (component / core-module / value /
    /// non-type Type source combinations …) still lands as
    /// [`RuntimeError::Unsupported`] for both flavours; wiring them
    /// belongs to the same round that closes the canon-lower ⇒
    /// callback dispatch path.
    ///
    /// Instance-typed imports satisfied by [`RefImportSource::Instance`]
    /// remain rejected as before — an already-instantiated
    /// [`RuntimeInstance`] does not (at this milestone) surface an
    /// interface-level bag-of-exports view the runtime could shape-
    /// check against; that arm's landing is orthogonal.
    fn validate_ref_imports(
        component: &Component,
        imports: &BTreeMap<String, RefImportSource<'_>>,
    ) -> Result<(), RuntimeError> {
        for imp in &component.imports {
            let name = imp.name.name.as_ref();
            let provided = match imports.get(name) {
                Some(src) => src,
                // Extern-type imports (e.g. `(import "message" (type (eq
                // TypeIdx(_))))` — emitted by `cargo component build` from
                // any world-level `use <iface>.{<types>...}` clause) are
                // identity-only per the Wall 7a documentation above: no
                // runtime handle is needed, only a compile-time equality
                // assertion the runtime doesn't yet enforce. Callers that
                // uniformly build HostCallback slots (the runtime-guest
                // harness at `crates/wasmcm-runtime-guest/src/exports.rs`
                // is the primary one) would otherwise be forced to
                // register a stub HostCallback for every type import. Skip
                // the UnsatisfiedImport gate for this case so the caller
                // may omit the entry entirely — the corresponding
                // HostCallback-satisfies-Type arm below still accepts an
                // explicitly-registered stub when a caller chooses to
                // supply one.
                None if matches!(imp.ty, ExternType::Type(_)) => continue,
                None => {
                    return Err(RuntimeError::UnsatisfiedImport { name: name.into() });
                }
            };
            // The Instance/Instance and HostCallback/Instance arms
            // both have empty validation bodies — clippy would fold
            // them, but they land here for different documented
            // reasons (Wall 10a alias projection versus Wall 2 opaque
            // callback), so keep them split.
            #[allow(clippy::match_same_arms)]
            match (provided, &imp.ty) {
                (RefImportSource::Instance(inst), ExternType::Func(_)) => {
                    if !inst.exports.contains_key(name) {
                        return Err(RuntimeError::ImportedExportMissing {
                            import_name: name.into(),
                            export_name: name.into(),
                        });
                    }
                }
                (RefImportSource::Instance(_), ExternType::Instance(_)) => {
                    // Wall 10a landed Origin::Import + Origin::Alias
                    // routing on the outer instance-space; the sandwich
                    // composition uses the alias branch to project the
                    // provider's exported interface into the app's
                    // instantiate-arg map, arriving here as a
                    // `RefImportSource::Instance(projected)`. Wall 11
                    // is what wires the downstream canon-lower target
                    // to walk that projected instance's exports — see
                    // `synthesize_canon_lower_func`'s Instance branch —
                    // and it stays gated by a companion binding-kind
                    // extension that lets shim components re-export
                    // an `Origin::Import` func directly. We accept the
                    // wiring here so the eventual diagnostic points at
                    // the canon-lower site instead of at this
                    // validator arm.
                }
                (
                    RefImportSource::HostCallback { .. },
                    ExternType::Func(_) | ExternType::Instance(_),
                ) => {
                    // HostCallback slots accept func-typed and
                    // instance-typed imports. The callback's declared
                    // `num_funcs` will be bounds-checked at dispatch
                    // time; here we only cross-check the caller
                    // named a declared import. No exports-map check
                    // is available (or needed) — the callback owns
                    // the shape opaquely.
                }
                (RefImportSource::HostCallback { num_funcs, .. }, ExternType::Type(_)) => {
                    // Companion to the `None` skip above: if a caller
                    // (typically the runtime-guest harness, which builds
                    // a HostCallback for every entry in the caller's
                    // frame) DID register a slot against an extern-type
                    // import, accept it as satisfying identity-only.
                    // `num_funcs` must be zero — types declare no
                    // functions to dispatch, so any non-zero count is
                    // an API mistake worth surfacing rather than
                    // silently accepting.
                    if *num_funcs != 0 {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-level import '{name}' is an extern-type \
                             (identity-only, {:?}) but the caller-supplied HostCallback \
                             declared num_funcs = {n} > 0 — extern-type imports have no \
                             functions to dispatch, so the slot's function count must be 0",
                            imp.ty,
                            n = num_funcs,
                        )));
                    }
                }
                (
                    RefImportSource::Type {
                        type_idx,
                        enclosing_type_space_len,
                    },
                    ExternType::Type(_),
                ) => {
                    // Wall 7a: the shim-component pattern imports
                    // types (e.g. `import type-pollable (sub
                    // resource)`) that a nested-component
                    // Instantiate satisfies with a
                    // `SortIdx::Type(_)` arg. Identity check only —
                    // confirm the passed ordinal is in the *producer's*
                    // (outer's) type space. The nested component's own
                    // `types_by_idx` is an unrelated space: bounds-
                    // checking against it spuriously rejects valid
                    // outer ordinals whenever the outer's type space
                    // extends beyond the nested's (e.g. the multi-
                    // shim wac composition surfacing
                    // `import-type-input-stream`). A full subtype
                    // check against the declared TypeBound belongs to
                    // the same round that lands cross-component type
                    // equality.
                    if type_idx.0 as usize >= *enclosing_type_space_len {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-level import '{name}' is satisfied by a type ordinal \
                             #{tix} that is outside the producer (outer) component's \
                             type space (len = {producer_len})",
                            tix = type_idx.0,
                            producer_len = enclosing_type_space_len,
                        )));
                    }
                }
                (RefImportSource::Type { .. }, _) => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "component-level import '{name}' has extern-type ({:?}) but is \
                         satisfied by a Type ordinal — Type sources only satisfy Type \
                         imports (Wall 7a)",
                        imp.ty,
                    )));
                }
                (RefImportSource::Func { .. }, ExternType::Func(_)) => {
                    // Wall 11: a func-typed import satisfied by a direct
                    // FuncHandle (produced by the outer's
                    // `(with "import-func-<name>" (func $canon-lifted))`
                    // arg-resolution path). The handle is a concrete
                    // callable; downstream shape checking happens where
                    // the binding is consumed (canon-lower synthesis and
                    // `try_bind_imported_func_export`).
                }
                (RefImportSource::Func { .. }, _) => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "component-level import '{name}' has extern-type ({:?}) but is \
                         satisfied by a direct FuncHandle — Func sources only satisfy \
                         Func imports (Wall 11)",
                        imp.ty,
                    )));
                }
                (
                    _,
                    ExternType::Component(_)
                    | ExternType::CoreModule(_)
                    | ExternType::Value(_)
                    | ExternType::Type(_),
                ) => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "component-level import '{name}' has an extern-type \
                         ({:?}) that no ImportedInstance flavour wires at this milestone",
                        imp.ty,
                    )));
                }
            }
        }
        // Also flag caller-supplied imports that do not correspond to
        // any declared import — a silent-typo guard.
        let declared: BTreeSet<&str> = component
            .imports
            .iter()
            .map(|i| i.name.name.as_ref())
            .collect();
        for provided_name in imports.keys() {
            if !declared.contains(provided_name.as_str()) {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "caller supplied an ImportedInstance under name '{provided_name}' but the \
                     component declares no matching import"
                )));
            }
        }
        Ok(())
    }

    /// Resolve one component export to a callable [`ExportBinding`].
    ///
    /// Two shapes are recognised:
    ///
    /// - The export's func-space entry has `Origin::Canon(...)` — a
    ///   locally-defined canon lift. Bind time reads the canon opts,
    ///   resolves the memory / realloc / post-return handles against
    ///   the just-instantiated core instances, and emits an
    ///   [`ExportBindingKind::Local`].
    /// - The export's func-space entry has `Origin::Alias(...)` and the
    ///   alias is `InstanceExport { sort: Func, instance, name }` — the
    ///   export is a projection out of a nested-component instance
    ///   (M7 composition). Bind time locates the corresponding
    ///   [`RuntimeInstance`] in `nested_instances`, checks that the
    ///   nested instance exports the projected name, and emits an
    ///   [`ExportBindingKind::Delegate`]. The actual call is driven by
    ///   the nested instance's own `call_export` when invoked.
    fn try_bind_export(
        &mut self,
        component: &Component,
        export: &wasmcm_ir::Export,
        core_instances: &[RuntimeCoreInstance],
        nested_instances: &[RuntimeInstance],
        imports: &BTreeMap<String, RefImportSource<'_>>,
    ) -> Result<Option<(String, ExportBinding)>, RuntimeError> {
        match export.target {
            SortIdx::Func(func_idx) => {
                let resolved = component.funcs.get(func_idx.0 as usize).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "export references a func index outside the func space".into(),
                    )
                })?;
                match resolved.origin {
                    Origin::Canon(canon_ordinal) => self
                        .bind_local_export(component, export, canon_ordinal, core_instances)
                        .map(Some),
                    Origin::Alias(alias_idx) => Self::try_bind_delegate_export(
                        component,
                        export,
                        alias_idx,
                        nested_instances,
                    ),
                    Origin::Import(import_ordinal) => Self::try_bind_imported_func_export(
                        component,
                        export,
                        import_ordinal,
                        imports,
                    ),
                    _ => Ok(None),
                }
            }
            SortIdx::Instance(instance_idx) => {
                Self::try_bind_instance_export(component, export, instance_idx.0, nested_instances)
            }
            _ => Ok(None),
        }
    }

    /// Wall 11: bind a func-typed export whose `Origin::Import` traces
    /// back to a component-level import satisfied by
    /// [`RefImportSource::Func`]. The wit-bindgen 0.36 shim-component
    /// pattern emits this shape — the shim imports
    /// `import-func-<name>` (Func-typed) and re-exports it under an
    /// interface-conventional name (`now`, `resolution`, ...). The
    /// outer that instantiates the shim supplies the underlying
    /// callable via the canon-lift-arg wire; here we lift that
    /// callable into an [`ExportBindingKind::ImportedFunc`] so a
    /// downstream canon-lower target walker (`synthesize_canon_lower_func`)
    /// can pull the handle out via
    /// [`RuntimeInstance::imported_func_handle`].
    ///
    /// Non-`RefImportSource::Func` satisfiers (HostCallback,
    /// Instance-backed, Type-backed) don't have a per-name callable to
    /// bind here; we return `Ok(None)` so those exports simply stay
    /// unbound at this milestone. That preserves the pre-Wall-11
    /// silent-skip behaviour for shapes we don't yet close, while
    /// letting the Wall-11-covered shape produce a callable.
    fn try_bind_imported_func_export(
        component: &Component,
        export: &wasmcm_ir::Export,
        import_ordinal: u32,
        imports: &BTreeMap<String, RefImportSource<'_>>,
    ) -> Result<Option<(String, ExportBinding)>, RuntimeError> {
        let imp = component
            .imports
            .get(import_ordinal as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "export '{name}' re-exports import ordinal #{import_ordinal} which is \
                 outside the component's import list",
                    name = export.name.name,
                ))
            })?;
        let import_name = imp.name.name.as_ref();
        let Some(source) = imports.get(import_name) else {
            // Missing import satisfaction would already have been
            // caught by validate_ref_imports; if we get here with no
            // entry, silently skip binding this export.
            return Ok(None);
        };
        match source {
            RefImportSource::Func {
                handle,
                func_ty,
                canon_opts,
                canon_opts_err,
            } => {
                // Wall 11 (call_export routing): materialise a full
                // LocalBinding view when the outer resolved canon opts
                // for this canon-lift arg. That view carries the
                // memory/realloc/string-encoding the outer's canon-lift
                // declared, letting `call_export_core` drive the shim's
                // re-export through the ordinary lower/call/lift
                // pipeline. Adapter + marshal_plan are intentionally
                // left off — the shim binding is a hop, not a
                // long-lived compile-cache target, and the R1 adapter
                // generator needs a canonical opts-owning site the
                // shim's re-export doesn't provide (adapter caching
                // keys on the compile-time-recognisable canon-lift the
                // outer already owns, not the shim's forward). The
                // interpreter walker's byte-identical output covers
                // this hop.
                //
                // Prefer the shim's OWN ascribed func-type over the
                // outer canon-lift's — the shim's export
                // `(func $f) (func (type $T))` ascription references
                // shim-local type indices, and the marshalling code
                // resolves `ValType::Ref(TypeIdx)` against `self.component`
                // (the shim). Falling back to the outer's stored
                // func_ty would leave `Ref(TypeIdx(N))` payloads
                // pointing into the outer's type space, where they
                // resolve to different types (typically a `TypeDef::Func`
                // rather than a `TypeDef::Defined`), tripping the
                // marshaller with a "type index N does not resolve to
                // a defined value type" diagnostic. Structural
                // equivalence between the two func_types is guaranteed
                // by the component-model's subtyping wire at
                // instantiate time; using the shim's is a scope-swap,
                // not a semantic change. When the ascription is
                // missing (rare for wit-bindgen output but permitted
                // by the component-model IR) we fall back to the
                // outer's func_ty — the marshalling may still refuse
                // aggregate shapes, but scalar-only re-exports keep
                // working.
                let effective_func_ty: FuncType = shim_ascribed_func_type(component, export)
                    .cloned()
                    .unwrap_or_else(|| func_ty.clone());
                let local = canon_opts.map(|opts| LocalBinding {
                    core_func: *handle,
                    func_ty: effective_func_ty.clone(),
                    signature: SignatureCache::from_func_type(&effective_func_ty),
                    canon_opts: opts,
                    adapter: GeneratedAdapter::NotAttempted,
                    marshal_plan: None,
                });
                let local_err = if local.is_none() {
                    canon_opts_err.clone()
                } else {
                    None
                };
                Ok(Some((
                    export.name.name.to_string(),
                    ExportBinding {
                        kind: ExportBindingKind::ImportedFunc(ImportedFuncBinding {
                            handle: *handle,
                            func_ty: effective_func_ty,
                            local,
                            local_err,
                        }),
                    },
                )))
            }
            RefImportSource::HostCallback { .. }
            | RefImportSource::Instance(_)
            | RefImportSource::Type { .. } => Ok(None),
        }
    }

    /// Wall 7b: bind an instance-typed export by walking the target
    /// instance ordinal back to a nested-component
    /// [`RuntimeInstance`] materialised earlier in the same
    /// instantiation pass. Emits [`ExportBindingKind::Instance`]
    /// carrying the nested-instance ordinal. Non-nested-component
    /// backings (an instance sourced from an outer alias, an as-yet-
    /// unsupported `Origin::Import` on the instance space, …) surface
    /// as [`RuntimeError::Unsupported`] with a diagnostic that
    /// pinpoints the offending arm.
    fn try_bind_instance_export(
        component: &Component,
        export: &wasmcm_ir::Export,
        instance_ordinal: u32,
        nested_instances: &[RuntimeInstance],
    ) -> Result<Option<(String, ExportBinding)>, RuntimeError> {
        // Wall 3 (M7 alias follow-through): use the path-aware
        // resolver so `alias export instance` chains project into the
        // sibling's own instance-typed exports rather than tripping
        // the direct-`Origin::Definition`-only refusal. The projection
        // chain flows into `InstanceExportBinding` where
        // `RuntimeInstance::project_instance_export` composes it with
        // the caller's `<iface>.<inner>` request at call time.
        let NestedInstancePath {
            nested_idx,
            projection,
        } = resolve_instance_ordinal_to_nested_path(component, instance_ordinal)?;
        if nested_instances.get(nested_idx).is_none() {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "instance-typed export '{name}' references nested component instance \
                 #{nested_idx} which was not materialised (component-instance list mismatch)",
                name = export.name.name,
            )));
        }
        Ok(Some((
            export.name.name.to_string(),
            ExportBinding {
                kind: ExportBindingKind::Instance(InstanceExportBinding {
                    nested_idx,
                    projection,
                }),
            },
        )))
    }

    /// Bind a `Local`-flavoured canon-lift export. Split out of
    /// [`Self::try_bind_export`] so the delegate branch stays isolated.
    fn bind_local_export(
        &mut self,
        component: &Component,
        export: &wasmcm_ir::Export,
        canon_ordinal: u32,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<(String, ExportBinding), RuntimeError> {
        let canon = component.canon.get(canon_ordinal as usize).ok_or_else(|| {
            RuntimeError::Unsupported("export's canon ordinal is outside the canon space".into())
        })?;
        let Canon::Lift {
            core_func,
            opts,
            ty,
        } = canon
        else {
            return Err(RuntimeError::Unsupported(
                "component func's canon entry is not a lift".into(),
            ));
        };

        // Cross-check the export's ascribed type against the canon
        // lift's target type (M3 review finding P1 #11). An
        // `ascribed = None` export is fine — the runtime uses the
        // canon lift's declared type directly. When both are present
        // and disagree, that's a validator-side inconsistency and we
        // refuse to bind the export.
        let export_declared = export_ascribed_func_type(export);
        if let Some(declared) = export_declared {
            if declared != *ty {
                return Err(RuntimeError::TypeMismatch {
                    export_declared: Some(declared),
                    canon_target: *ty,
                });
            }
        }

        let func_handle = self.resolve_canon_lift_target(component, *core_func, core_instances)?;
        // Resolve typeidx through the per-sort resolution table
        // (types_by_idx) — the producer vector `component.types` only
        // holds direct definitions, whereas the typeidx space also
        // accumulates entries introduced by imports / aliases /
        // component-level exports (see M4 review). Definition(k) points
        // back into `component.types[k]`.
        let func_ty = resolve_type_def(component, *ty)
            .and_then(|def| match def {
                TypeDef::Func(f) => Some(f),
                _ => None,
            })
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "canon lift's ty index does not point at a func type".into(),
                )
            })?
            .clone();

        let canon_opts =
            self.resolve_canon_opts(component, opts, core_instances, &func_ty, component)?;

        let adapter = self.try_generate_adapter(component, &func_ty, opts, func_handle);

        // M10 R3 (ADR-007): precompile a marshal plan for the covered
        // surface (scalar / record / tuple / enum / flags / own /
        // borrow — no memory-mode, no variant/option/result payloads).
        // When the plan is present the call-time dispatch bypasses the
        // interpreter's recursive walker in `marshal::lower_flat_value`
        // / `lift_flat_value`. When it's `None` (or `Err`), the
        // interpreter path remains authoritative — no behaviour change,
        // just no speedup. Plan build errors are downgraded to `None`
        // so a genuinely broken IR does not silently prevent the
        // interpreter from ever running. Honours the
        // [`Runtime::plan_enabled`] toggle so bench harnesses can
        // isolate the plan's contribution.
        let marshal_plan = if self.plan_enabled {
            plan::MarshalPlan::try_build(component, &func_ty)
                .unwrap_or(None)
                .map(Arc::new)
        } else {
            None
        };

        let name = export.name.name.to_string();
        Ok((
            name,
            ExportBinding {
                kind: ExportBindingKind::Local(LocalBinding {
                    core_func: func_handle,
                    func_ty: func_ty.clone(),
                    signature: SignatureCache::from_func_type(&func_ty),
                    canon_opts,
                    adapter,
                    marshal_plan,
                }),
            },
        ))
    }

    /// M10 R1: attempt to generate + compile a canon-lift adapter for
    /// this export's `(func_ty, canon_opts)` tuple.
    ///
    /// The heavy lifting lives in
    /// [`wasmcm_adapter_gen::generate_lift_adapter`]; this method wires
    /// it in via a [`ComponentTypeResolver`] shim and threads the
    /// resulting bytes through [`HostEngine::compile`] with a
    /// runtime-level cache so shape-identical exports across multiple
    /// components / instances re-use one compilation.
    ///
    /// Returns:
    /// - [`GeneratedAdapter::NotAttempted`] when the runtime's
    ///   [`AdapterPolicy`] is [`AdapterPolicy::Disabled`].
    /// - [`GeneratedAdapter::Compiled`] on success.
    /// - [`GeneratedAdapter::Deferred`] if the generator refuses
    ///   (memory-mode, deferred value family, unresolved ref) or if
    ///   the engine fails to compile the bytes.
    ///
    /// This method never surfaces an error to the caller — every
    /// failure mode is folded into [`GeneratedAdapter::Deferred`] so
    /// the runtime falls back to the interpreter silently. That
    /// mirrors the R1 design contract: the generated path is an
    /// *optimisation*, and the reference (interpreter) path stays
    /// authoritative.
    fn try_generate_adapter(
        &mut self,
        component: &Component,
        func_ty: &FuncType,
        opts: &CanonOpts,
        core_target: FuncHandle,
    ) -> GeneratedAdapter {
        if matches!(self.adapter_policy, AdapterPolicy::Disabled) {
            return GeneratedAdapter::NotAttempted;
        }

        // Eligibility gate: skip generation for any shape where the
        // runtime's interpreter path would take the memory-mode
        // branch — either because a value transitively needs guest
        // memory (string / list / error-context) OR because the
        // combined flat count exceeds `MAX_FLAT_PARAMS` /
        // `MAX_FLAT_RESULTS` and the params/results spill to a
        // realloc'd tuple.
        //
        // The R1 generator's flat-passthrough body emits an adapter
        // whose signature IS the flat form, which does not match the
        // core func's `(...) -> i32-pointer` signature in the spill
        // case. Skipping here keeps the cache honest — every entry
        // in the cache corresponds to a shape the R2 invocation path
        // can safely wire up.
        match func_signature_needs_memory(component, func_ty) {
            Ok(true) => {
                return GeneratedAdapter::Deferred {
                    reason: "func signature needs memory-mode marshalling; R2 covers this",
                };
            }
            Err(_) => {
                return GeneratedAdapter::Deferred {
                    reason: "could not decide memory-mode eligibility",
                };
            }
            Ok(false) => {}
        }

        // Fingerprint first so we can consult the cache before doing
        // the encode work. A `None` fingerprint means "shape carries a
        // ref we can't resolve" — fall back cleanly.
        let Some(fingerprint) = fingerprint_func_type(component, func_ty) else {
            return GeneratedAdapter::Deferred {
                reason: "func type carries an unresolvable type ref",
            };
        };
        // The cache is keyed on shape + direction + string-encoding —
        // NOT on the concrete target-func or post-return handles. Two
        // exports whose canon-lift for `add(u32, u32) -> u32` differ
        // only in which core-func index the target lives at share one
        // cached compilation.
        //
        // We deliberately do NOT include post-return in the key or in
        // the emitted body: the runtime still calls post-return
        // itself after the adapter returns (see call_export_core's
        // `post_return_ctx` block). Baking the post-return call into
        // the adapter would either double-fire it or force the
        // runtime to special-case the adapter path — neither pays for
        // itself at R1.
        let key = AdapterCacheKey {
            fingerprint,
            direction: AdapterDirection::Lift,
            has_post_return: false,
            string_encoding: string_encoding_tag(opts.string_encoding),
        };
        let module = if let Some(entry) = self.adapter_cache.get(&key) {
            entry.module
        } else {
            let resolver = ComponentTypeResolver(component);
            let bytes = match generate_lift_adapter(
                func_ty,
                &resolver,
                /* memory_idx     */ 0,
                /* realloc_idx    */ 0,
                /* post_return    */ None,
                /* core_target    */ 0,
                opts.string_encoding,
            ) {
                Ok(b) => b,
                Err(e) => {
                    return GeneratedAdapter::Deferred {
                        reason: gen_error_reason(&e),
                    };
                }
            };
            let Ok(m) = self.engine.compile(&bytes) else {
                return GeneratedAdapter::Deferred {
                    reason: "engine rejected the generated adapter bytes",
                };
            };
            self.adapter_cache
                .insert(key, AdapterCacheEntry { module: m });
            m
        };

        // The generator emits every adapter with `core_target_idx = 0`
        // so the target's import wire is always `wasmcm:adapter-poc /
        // f0`. Wire the actual target FuncHandle through the new
        // `ExternBinding::CoreFunc` — engines resolve this to a direct
        // cross-instance link (no host callback), so per-call cost
        // stays engine-native.
        let target_key = ImportKey {
            module: "wasmcm:adapter-poc".to_string(),
            name: "f0".to_string(),
        };
        let imports = [ExternImport {
            key: target_key,
            binding: ExternBinding::CoreFunc(core_target),
        }];
        let Ok(adapter_instance) = self.engine.instantiate(module, &imports) else {
            return GeneratedAdapter::Deferred {
                reason: "engine rejected the adapter instantiation (import wiring)",
            };
        };
        let Ok(Some(adapter_func)) = self
            .engine
            .instance_export_func(adapter_instance, "adapter")
        else {
            return GeneratedAdapter::Deferred {
                reason: "adapter instance did not expose the `adapter` export",
            };
        };
        GeneratedAdapter::Compiled {
            module,
            adapter_instance,
            adapter_func,
        }
    }

    /// Bind an export whose func-space entry is `Origin::Alias(...)`.
    ///
    /// The only shape we recognise for M7 is
    /// `Alias::InstanceExport { sort: Func, instance, name }` naming a
    /// component-level instance that resolves to a
    /// [`ComponentInstance::Instantiate`] entry — i.e. a nested
    /// component we already materialised as a
    /// [`RuntimeInstance`]. Anything else (outer aliases into the
    /// enclosing scope, aliases through as-yet-unsupported
    /// component-instance flavours, non-func projections) returns
    /// [`RuntimeError::Unsupported`] with a diagnostic that pinpoints
    /// the offending arm.
    fn try_bind_delegate_export(
        component: &Component,
        export: &wasmcm_ir::Export,
        alias_idx: u32,
        nested_instances: &[RuntimeInstance],
    ) -> Result<Option<(String, ExportBinding)>, RuntimeError> {
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported("export alias index outside the alias space".into())
        })?;
        let (sort, instance, name_id) = match alias {
            Alias::InstanceExport {
                sort,
                instance,
                name,
            } => (*sort, *instance, *name),
            Alias::CoreInstanceExport { .. } => {
                return Err(RuntimeError::Unsupported(
                    "component-level export cannot alias through a core-instance export".into(),
                ));
            }
            Alias::Outer { .. } => {
                return Err(RuntimeError::Unsupported(
                    "component-level export aliased via `alias outer` at M7 (only nested \
                     instance-export projections are wired)"
                        .into(),
                ));
            }
        };
        if !matches!(sort, SortTag::Func) {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "component-level export delegates through alias with unsupported sort \
                 {sort:?} (only Func is wired at M7)"
            )));
        }
        let nested_idx = resolve_instance_ordinal_to_nested_idx(component, instance)?;
        let nested = nested_instances.get(nested_idx).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "export alias references nested component instance #{nested_idx} which was \
                 not materialised (component-instance list mismatch)"
            ))
        })?;
        let projected_name = component.strings.get(name_id).ok_or_else(|| {
            RuntimeError::Unsupported(
                "alias projected export name missing from the string table".into(),
            )
        })?;
        if !nested.exports.contains_key(projected_name) {
            return Err(RuntimeError::ImportedExportMissing {
                import_name: export.name.name.to_string(),
                export_name: projected_name.into(),
            });
        }
        let outer_name = export.name.name.to_string();
        Ok(Some((
            outer_name,
            ExportBinding {
                kind: ExportBindingKind::Delegate(DelegateBinding {
                    nested_idx,
                    export_name: projected_name.into(),
                }),
            },
        )))
    }

    /// Walk `core_funcs[core_func] → aliases[..] → core_instances[..]`
    /// to obtain the runtime [`FuncHandle`] for a canon lift's target.
    fn resolve_canon_lift_target(
        &mut self,
        component: &Component,
        core_func: wasmcm_ir::CoreFuncIdx,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<FuncHandle, RuntimeError> {
        self.resolve_core_func(component, core_func, core_instances)
    }

    /// Resolve a `CoreFuncIdx` (aliased from a core-instance export)
    /// to a runtime [`FuncHandle`]. Shared by the canon-lift target
    /// resolver and the canon-opt resolver.
    ///
    /// Non-`Origin::Canon` shapes go through the classic path — walk
    /// the alias chain to a `(instance, name)` pair and look up the
    /// name on the source [`RuntimeCoreInstance`]. `Origin::Canon` is
    /// rejected here: synthesizing a callback-backed handle needs the
    /// caller's `HostCallback` map, which this reference-shape signature
    /// does not carry. Callers on the inline-exports /
    /// instantiate-with-args path route through
    /// [`Self::resolve_core_func_with_synth`] instead.
    fn resolve_core_func(
        &mut self,
        component: &Component,
        core_func: CoreFuncIdx,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<FuncHandle, RuntimeError> {
        let core_func_entry = component
            .core_funcs
            .get(core_func.0 as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported("core-func index outside the core-func space".into())
            })?;
        match core_func_entry.origin {
            Origin::Alias(alias_idx) => {
                self.resolve_core_func_via_alias(component, alias_idx, core_instances)
            }
            Origin::Canon(_) => Err(RuntimeError::Unsupported(
                "core-func has Origin::Canon in a context where only alias-chain \
                 resolution is available (callers on the inline-exports / \
                 instantiate-with-args path go through resolve_core_func_with_synth)"
                    .into(),
            )),
            _ => Err(RuntimeError::Unsupported(
                "core-func origin is not resolvable via alias-chain".into(),
            )),
        }
    }

    /// Same as [`Self::resolve_core_func`] but also handles the
    /// `Origin::Canon` case by materialising a callback-backed
    /// [`FuncHandle`] whose invocation drives the runtime's
    /// canon-lower ⇒ `HostCallback` bridge.
    ///
    /// Cached in `cache` so the same canon-lower ordinal never
    /// synthesizes twice within one instantiation. Requires the
    /// caller-supplied `imports` map because the synthesised closure
    /// needs the [`HostCallbackDispatch`] the caller wired.
    fn resolve_core_func_with_synth(
        &mut self,
        component: &Arc<Component>,
        core_func: CoreFuncIdx,
        core_instances: &[RuntimeCoreInstance],
        cache: &mut BTreeMap<u32, FuncHandle>,
        imports: &BTreeMap<String, RefImportSource<'_>>,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_func_entry = component
            .core_funcs
            .get(core_func.0 as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported("core-func index outside the core-func space".into())
            })?;
        match core_func_entry.origin {
            Origin::Alias(alias_idx) => {
                self.resolve_core_func_via_alias(component, alias_idx, core_instances)
            }
            Origin::Canon(canon_ordinal) => {
                if let Some(cached) = cache.get(&canon_ordinal) {
                    return Ok(*cached);
                }
                let handle = self.synthesize_canon_lower_func(
                    component,
                    canon_ordinal,
                    imports,
                    resources,
                    core_instances,
                )?;
                cache.insert(canon_ordinal, handle);
                Ok(handle)
            }
            _ => Err(RuntimeError::Unsupported(
                "core-func origin is neither Alias nor Canon".into(),
            )),
        }
    }

    /// Shared alias-chain leg of [`Self::resolve_core_func`] and
    /// [`Self::resolve_core_func_with_synth`].
    fn resolve_core_func_via_alias(
        &mut self,
        component: &Component,
        alias_idx: u32,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<FuncHandle, RuntimeError> {
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported("core-func alias index outside the alias space".into())
        })?;
        let (instance_idx, name_id) = match alias {
            Alias::CoreInstanceExport {
                sort,
                instance,
                name,
            } => {
                if !matches!(sort, SortTag::CoreFunc) {
                    return Err(RuntimeError::Unsupported(
                        "core-func alias is not a core-func alias".into(),
                    ));
                }
                (*instance, *name)
            }
            Alias::InstanceExport { .. } | Alias::Outer { .. } => {
                return Err(RuntimeError::Unsupported(
                    "core-func alias is not a core-instance-export alias".into(),
                ));
            }
        };
        let src = core_instances.get(instance_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported("core-func alias references an unknown core instance".into())
        })?;
        let export_name = component.strings.get(name_id).ok_or_else(|| {
            RuntimeError::Unsupported("core-func alias name missing from the string table".into())
        })?;
        match src {
            RuntimeCoreInstance::Engine(inst) => self
                .engine
                .instance_export_func(*inst, export_name)?
                .ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "core instance is missing the func export '{export_name}'"
                    )))
                }),
            RuntimeCoreInstance::Inline(inline) => {
                inline.funcs.get(export_name).copied().ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "inline core instance has no func export '{export_name}'"
                    )))
                })
            }
        }
    }

    /// Synthesize a [`FuncHandle`] whose invocation drives the
    /// runtime's canon-lower ⇒ `HostCallback` bridge.
    ///
    /// Given a `canon lower` ordinal:
    ///
    /// 1. Look up `component.canon[ordinal]` — must be `Canon::Lower{
    ///    func, opts }`.
    /// 2. Walk `component.funcs[func]` to its `Alias::InstanceExport`
    ///    entry and, from there, back to the component-level instance
    ///    the alias projects out of. That instance MUST have
    ///    `Origin::Import(k)` — this synthesis only wires imports.
    /// 3. Look up `imports[import_name]` and require the
    ///    [`RefImportSource::HostCallback`] flavour — otherwise we
    ///    have no dispatcher to call.
    /// 4. Compute the `func_idx` within the interface (the ordinal of
    ///    the alias's projected name in the imported instance's
    ///    export list).
    /// 5. Cache the dispatch + FuncType + func_idx in a closure and
    ///    call [`HostEngine::create_host_func`] to obtain a
    ///    [`FuncHandle`] the runtime can hand into a target module's
    ///    imports via [`ExternBinding::CoreFunc`].
    ///
    /// The synthesized closure handles scalar signatures directly
    /// (Value ⇔ ComponentValue by discriminant match). Aggregate /
    /// string / list / handle args or results — where the canonical
    /// ABI would spill through the target module's memory — surface
    /// as `Error::UnsupportedFeature` at *invocation time*, not at
    /// synthesis time; that keeps the shape-agnostic wire path open
    /// for callers whose exercised subset stays scalar (which is
    /// exactly the wasi:host/primitives case the sandwich test needs).
    #[allow(clippy::too_many_lines)]
    fn synthesize_canon_lower_func(
        &mut self,
        component: &Arc<Component>,
        canon_ordinal: u32,
        imports: &BTreeMap<String, RefImportSource<'_>>,
        resources: &InstanceResources,
        // M12e-beta.3: consulted only when `Canon::Lower { opts, .. }`
        // declares `opts.callback = Some(_)`; the referenced
        // [`CoreFuncIdx`] is resolved against the currently-instantiating
        // component's core-instance space to obtain the callback's
        // [`FuncHandle`], captured in the async trampoline synthesized
        // below. Every other synth path ignores it — pure scalar
        // canon-lowers never touch `core_instances`.
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<FuncHandle, RuntimeError> {
        let canon = component.canon.get(canon_ordinal as usize).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "canon ordinal #{canon_ordinal} outside the canon space",
            ))
        })?;
        // wit-bindgen 0.36+ carryover: resource-canon core-func imports
        // synthesize into `HostFuncCallback`-backed trampolines that
        // capture the shared `CanonResourceRegistry` and drive it at
        // guest-call time. Each op has a fixed core-Wasm signature
        // derived from the resource type's declared rep (I32 in every
        // known component today) plus a handle slot for drop / rep.
        //
        // These arms compose with `Canon::Lower` on the "canon in a
        // core-func slot" wire — the outer `resolve_core_func_with_synth`
        // caches the returned handle so an alias chain that references
        // the same canon ordinal twice only pays synthesis once.
        match canon {
            Canon::ResourceNew(target) => {
                return self.synthesize_resource_new_trampoline(
                    component,
                    *target,
                    resources,
                );
            }
            Canon::ResourceDrop(target) => {
                return self.synthesize_resource_drop_trampoline(
                    component,
                    *target,
                    resources,
                );
            }
            Canon::ResourceRep(target) => {
                return self.synthesize_resource_rep_trampoline(
                    component,
                    *target,
                    resources,
                );
            }
            // M12a Error-Context: three concrete arms that capture the
            // shared error-context handle table and drive it at
            // guest-call time.  Signatures follow the canonical ABI:
            // `new` mints a handle over `[msg_ptr, msg_len]`;
            // `debug-message` writes `(ptr, len)` at `[handle,
            // out_ptr]`; `drop` releases a handle.  See
            // `docs/holdout-1-async-cm-scoping.md` §M12a and the
            // per-op notes on each `synthesize_error_context_*`
            // helper.
            Canon::ErrorContextNew { opts: _ } => {
                return self.synthesize_error_context_new_trampoline(resources);
            }
            Canon::ErrorContextDebugMessage { opts: _ } => {
                return self.synthesize_error_context_debug_message_trampoline(resources);
            }
            Canon::ErrorContextDrop => {
                return self.synthesize_error_context_drop_trampoline(resources);
            }
            // M12b Futures tier A (resolve-then-read). See
            // `synthesize_future_*_trampoline` inline notes for the
            // per-op signature + state-machine choices.
            Canon::FutureNew(ty) => {
                return self.synthesize_future_new_trampoline(*ty, resources);
            }
            Canon::FutureRead { ty, opts: _ } => {
                return self.synthesize_future_read_trampoline(*ty, resources);
            }
            Canon::FutureWrite { ty, opts: _ } => {
                return self.synthesize_future_write_trampoline(*ty, resources);
            }
            Canon::FutureCancelRead { ty, async_: _ } => {
                return self.synthesize_future_cancel_read_trampoline(*ty, resources);
            }
            Canon::FutureCancelWrite { ty, async_: _ } => {
                return self.synthesize_future_cancel_write_trampoline(*ty, resources);
            }
            Canon::FutureDropReadable(ty) => {
                return self.synthesize_future_drop_readable_trampoline(*ty, resources);
            }
            Canon::FutureDropWritable(ty) => {
                return self.synthesize_future_drop_writable_trampoline(*ty, resources);
            }
            // M12e-alpha waitable-set arms + adjacent async-task
            // diagnostic-only arms. See `synthesize_waitable_*` and
            // `synthesize_(task|subtask)_*` for the per-op tier
            // boundaries + M12e-beta pointers.
            Canon::WaitableSetNew => {
                return self.synthesize_waitable_set_new_trampoline(resources);
            }
            Canon::WaitableJoin => {
                return self.synthesize_waitable_join_trampoline(resources);
            }
            Canon::WaitableSetPoll { cancellable: _, memory: _ } => {
                return self.synthesize_waitable_set_poll_trampoline(resources);
            }
            Canon::WaitableSetWait { cancellable: _, memory: _ } => {
                return self.synthesize_waitable_set_wait_trampoline(resources);
            }
            Canon::WaitableSetDrop => {
                return self.synthesize_waitable_set_drop_trampoline(resources);
            }
            Canon::TaskCancel => {
                return self.synthesize_task_cancel_trampoline();
            }
            Canon::SubtaskCancel { async_: _ } => {
                return self.synthesize_subtask_cancel_trampoline();
            }
            Canon::SubtaskDrop => {
                return self.synthesize_subtask_drop_trampoline();
            }
            // M12d Streams tier A. See `synthesize_stream_*_trampoline`
            // inline notes for per-op signature + state-machine
            // choices. The `{count, status}` bit-packed return word is
            // computed in-trampoline; see the [`stream_status`] module
            // for the packing.
            Canon::StreamNew(ty) => {
                return self.synthesize_stream_new_trampoline(*ty, resources);
            }
            Canon::StreamRead { ty, opts: _ } => {
                return self.synthesize_stream_read_trampoline(*ty, resources);
            }
            Canon::StreamWrite { ty, opts } => {
                return self.synthesize_stream_write_trampoline(
                    *ty,
                    opts,
                    component,
                    core_instances,
                    resources,
                );
            }
            Canon::StreamCancelRead { ty, async_: _ } => {
                return self.synthesize_stream_cancel_read_trampoline(*ty, resources);
            }
            Canon::StreamCancelWrite { ty, async_: _ } => {
                return self.synthesize_stream_cancel_write_trampoline(*ty, resources);
            }
            Canon::StreamDropReadable(ty) => {
                return self.synthesize_stream_drop_readable_trampoline(*ty, resources);
            }
            Canon::StreamDropWritable(ty) => {
                return self.synthesize_stream_drop_writable_trampoline(*ty, resources);
            }
            // M12c Async-task minimal.  See per-op synthesis-notes on
            // `synthesize_task_return_trampoline` / `synthesize_context_*` /
            // `synthesize_backpressure_*` for the trampoline shapes.
            Canon::TaskReturn { result, opts } => {
                return self.synthesize_task_return_trampoline(
                    component,
                    result.clone(),
                    opts,
                    core_instances,
                    resources,
                );
            }
            Canon::ContextGet { ty, slot } => {
                return self.synthesize_context_get_trampoline(*ty, *slot, resources);
            }
            Canon::ContextSet { ty, slot } => {
                return self.synthesize_context_set_trampoline(*ty, *slot, resources);
            }
            Canon::BackpressureInc => {
                return self.synthesize_backpressure_inc_trampoline(resources);
            }
            Canon::BackpressureDec => {
                return self.synthesize_backpressure_dec_trampoline(resources);
            }
            _ => {}
        }
        let Canon::Lower { func, opts } = canon else {
            // Give callers a specific diagnostic naming *what* kind of
            // canon shows up in the core-func space — the generic "not
            // a canon-lower entry" message hid whether we hit a
            // resource canon (handled above via
            // `synthesize_resource_{new,drop,rep}_trampoline`), an
            // error-context canon (handled by
            // `synthesize_error_context_*_trampoline` — M12a), a future
            // canon (handled via `synthesize_future_*_trampoline` —
            // M12b), or a deferred canon (async / stream / waitables /
            // threads — the remaining async-CM sub-milestones).
            let detail = match canon {
                Canon::ResourceNew(_)
                | Canon::ResourceDrop(_)
                | Canon::ResourceRep(_) => {
                    unreachable!("resource-canon arms handled above the let-else")
                }
                Canon::ErrorContextNew { .. }
                | Canon::ErrorContextDebugMessage { .. }
                | Canon::ErrorContextDrop => {
                    unreachable!(
                        "error-context-canon arms handled above the let-else (M12a)"
                    )
                }
                Canon::FutureNew(_)
                | Canon::FutureRead { .. }
                | Canon::FutureWrite { .. }
                | Canon::FutureCancelRead { .. }
                | Canon::FutureCancelWrite { .. }
                | Canon::FutureDropReadable(_)
                | Canon::FutureDropWritable(_) => {
                    unreachable!("future-canon arms handled above the let-else (M12b)")
                }
                Canon::WaitableSetNew
                | Canon::WaitableSetWait { .. }
                | Canon::WaitableSetPoll { .. }
                | Canon::WaitableSetDrop
                | Canon::WaitableJoin
                | Canon::TaskCancel
                | Canon::SubtaskCancel { .. }
                | Canon::SubtaskDrop => {
                    unreachable!(
                        "waitable / task.cancel / subtask.* arms handled above the \
                         let-else (M12e-alpha)"
                    )
                }
                Canon::StreamNew(_)
                | Canon::StreamRead { .. }
                | Canon::StreamWrite { .. }
                | Canon::StreamCancelRead { .. }
                | Canon::StreamCancelWrite { .. }
                | Canon::StreamDropReadable(_)
                | Canon::StreamDropWritable(_) => {
                    unreachable!("stream-canon arms handled above the let-else (M12d)")
                }
                Canon::TaskReturn { .. }
                | Canon::ContextGet { .. }
                | Canon::ContextSet { .. }
                | Canon::BackpressureInc
                | Canon::BackpressureDec => {
                    unreachable!(
                        "async-task-canon arms handled above the let-else (M12c)"
                    )
                }
                Canon::Deferred(d) => alloc::format!(
                    "Canon::Deferred(kind={:?}, feature={:?}) — canon opcodes in the \
                     async/waitables/threads families are recognised by the parser \
                     but their runtime dispatch belongs to a later async-CM \
                     sub-milestone (M12c async-task, M12e waitables + scheduler)",
                    d.kind, d.feature,
                ),
                // Lift is the only remaining executable arm; it produces a
                // component-space func, not a core-space one, so hitting
                // it here is a real wire error rather than a deferred gap.
                Canon::Lift { .. } => {
                    "Canon::Lift referenced as a core-func origin — canon-lift produces \
                     a component-space func handle, not a core-space one"
                        .into()
                }
                Canon::Lower { .. } => unreachable!("checked by outer let-else"),
            };
            return Err(RuntimeError::Unsupported(alloc::format!(
                "canon ordinal #{canon_ordinal} referenced as a core-func origin: {detail}",
            )));
        };
        // M12e-beta.3: resolve `opts.callback` (a CoreFuncIdx pointing
        // into the currently-instantiating component's core-func
        // space) into a `FuncHandle` we can invoke later. When set,
        // the mint-helper tail routes the trampoline through
        // [`HostEngine::create_host_func_async`] so the trampoline
        // body can fire the callback via `engine.call` after the
        // underlying host dispatch returns — no host cooperation
        // required. When unset, the trampoline uses the classic sync
        // path.
        let callback_handle: Option<FuncHandle> = match opts.callback {
            Some(cb_idx) => Some(self.resolve_core_func(component, cb_idx, core_instances)?),
            None => None,
        };
        // Holdout-3 memory-mode context: derive from the canon-lower's
        // own canonical opts. `(memory M) (realloc R) string-encoding=E`
        // is exactly the tuple a memory-mode trampoline needs to lift
        // args off / lower results back onto the flat wire — mid-call
        // the guest will have marshalled `string` / `list<T>` payloads
        // into `M` via `R`, so the trampoline must read + write against
        // that same pair. Resolving the CoreMemIdx / CoreFuncIdx against
        // `core_instances` gives us `MemoryHandle` / `FuncHandle` values
        // captured into the trampoline's `'static` closure.
        //
        // Falls back to the caller-supplied `RefImportSource::HostCallback::memory`
        // field when the canon lower carries no memory / realloc opts —
        // e.g. a scalar-only shim that was hand-wired against a host
        // that supplied its own memory context.  In practice, wit-
        // bindgen-shaped shim components always name their outer core
        // memory + realloc when the interface's flat signature carries
        // any memory-mode leaf, so the opts-derived branch is the one
        // that actually fires for adapter-wasm-cm & friends.
        //
        // M7 wall #5: accept `(memory M)`-only opts (no `(realloc R)`)
        // and synthesize a null-sentinel realloc handle. wit-bindgen
        // omits `(realloc R)` from a canon-lower whenever the
        // interface's flat signature never invokes guest-side
        // allocation — the common shape is a results-spill retptr that
        // holds only fixed-size discriminant + handle bytes (e.g.
        // `wasi:cli/terminal-stdin.get-terminal-stdin() ->
        // option<terminal-input>` — the ValShape is `Aggregate` and
        // `store_value_at_dyn` writes an [i32,i32] discriminant/handle
        // pair without touching realloc). If a subsequent lift/lower
        // path DOES reach `call_realloc_dyn` against the null-sentinel
        // FuncHandle the engine will surface a clean trap rather than
        // silently corrupt guest state. Mirrors the memory-only pattern
        // already used by [`Self::synthesize_task_return_trampoline`]
        // for the M12c `canon task.return (memory M)` lift-only site.
        let opts_derived_memory: Option<HostCallbackMemory> =
            match (opts.memory, opts.realloc) {
                (Some(mem_idx), Some(realloc_idx)) => {
                    let memory = self.resolve_core_mem(component, mem_idx, core_instances)?;
                    let realloc =
                        self.resolve_core_func(component, realloc_idx, core_instances)?;
                    Some(HostCallbackMemory {
                        memory,
                        realloc,
                        string_encoding: opts.string_encoding,
                    })
                }
                (Some(mem_idx), None) => {
                    let memory = self.resolve_core_mem(component, mem_idx, core_instances)?;
                    Some(HostCallbackMemory {
                        memory,
                        realloc: wasmcm_host_api::FuncHandle::new(0, 0),
                        string_encoding: opts.string_encoding,
                    })
                }
                _ => None,
            };
        // Walk component.funcs[func] to find the underlying alias.
        let f_entry = component.funcs.get(func.0 as usize).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "canon-lower func-idx #{fx} is outside the component-func space",
                fx = func.0,
            ))
        })?;
        let alias_idx = match f_entry.origin {
            Origin::Alias(idx) => idx,
            other => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower target func has origin {other:?} — only Alias into an \
                     imported instance is wired (canon-lifted or re-canon-lowered \
                     targets need distinct plumbing)"
                )));
            }
        };
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported("canon-lower alias index outside the alias space".into())
        })?;
        let (instance_ordinal, projected_name_id) = match alias {
            Alias::InstanceExport {
                sort,
                instance,
                name,
            } => {
                if !matches!(sort, SortTag::Func) {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "canon-lower target alias projects sort {sort:?} — expected Func",
                    )));
                }
                (*instance, *name)
            }
            _ => {
                return Err(RuntimeError::Unsupported(
                    "canon-lower target alias is not an `alias export instance` projection".into(),
                ));
            }
        };
        let instance_entry = component
            .instances_by_idx
            .get(instance_ordinal as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "canon-lower alias references instance-space ordinal #{instance_ordinal} \
                     which is outside instances_by_idx",
                ))
            })?;
        let import_ordinal = match instance_entry.origin {
            Origin::Import(k) => k,
            other => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower alias references instance-space ordinal #{instance_ordinal} \
                     with origin {other:?} — only Import is wired for the HostCallback \
                     bridge"
                )));
            }
        };
        let import_entry = component
            .imports
            .get(import_ordinal as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "canon-lower target imports ordinal #{import_ordinal} which is outside \
                 the component's import list",
                ))
            })?;
        let import_name = import_entry.name.name.to_string();
        let projected_name = component.strings.get(projected_name_id).ok_or_else(|| {
            RuntimeError::Unsupported(
                "canon-lower projected name missing from the string table".into(),
            )
        })?;
        // Look up the caller-supplied source for that import name.
        //
        // The HostCallback arm mints a scalar trampoline (Wall 2 shape).
        // The Instance arm (Wall 11) walks into the projected
        // [`RuntimeInstance`]'s exports for `projected_name` — when
        // that binding is an [`ExportBindingKind::ImportedFunc`] (a
        // shim-component re-export of one of its own Origin::Import
        // funcs), return the already-resolved FuncHandle directly.
        // The Func arm (Wall 11) — currently unreachable at this
        // outer-canon-lower site since func-typed imports on the
        // canon-lower's outer are declared instance-typed by the
        // shim-component pattern — is kept for symmetry.
        let (dispatch, num_funcs, memory_ctx, provider_func_names) = match imports.get(&import_name) {
            Some(RefImportSource::HostCallback {
                dispatch,
                num_funcs,
                memory,
                provider_func_names,
                ..
            }) => (
                alloc::sync::Arc::clone(dispatch),
                *num_funcs,
                memory.clone(),
                alloc::sync::Arc::clone(provider_func_names),
            ),
            Some(RefImportSource::Instance(shim_inst)) => {
                // Wall 11: cross-component invocation through a
                // projected shim's exports. Look up the shim's export
                // for `projected_name` — Wall 11 binds these as
                // [`ExportBindingKind::ImportedFunc`] via
                // `try_bind_imported_func_export`. When present, the
                // resolved handle is the underlying core func the outer
                // canon-lift arg wired. That handle IS the callable —
                // for scalar-only signatures (which the sandwich
                // exercises), we can return it directly as the
                // canon-lower's target so the consumer's core module
                // links to it via `ExternBinding::CoreFunc` with no
                // trampoline overhead. The engine re-typechecks the
                // wiring at core-instance instantiation time, so a
                // mismatch between the interface's declared func type
                // and the ImportedFunc's stored one surfaces there
                // rather than needing a duplicated shape check here.
                if let Some((handle, shim_func_ty, shim_outer_opts)) =
                    shim_inst.imported_func_handle_and_opts(projected_name)
                {
                    // Wall 6: the shim's exported handle is a raw core
                    // func whose signature was determined by whichever
                    // engine-side shape produced it — typically a
                    // canon-lift target on the source side, giving the
                    // LIFT flat form
                    // (`flatten_functype(_, _, 'lift')` in
                    // `CanonicalABI.md`). The *current* canon-lower
                    // needs the LOWER flat form
                    // (`flatten_functype(_, _, 'lower')`). The two
                    // agree for scalars and for aggregates whose flat
                    // results fit inside `MAX_FLAT_RESULTS`, but they
                    // diverge whenever the CM result spills through
                    // the retptr rule: lift returns the retptr, lower
                    // accepts it as a trailing param.
                    //
                    // Wall 6 detects the mismatch and either delegates
                    // to the Wall 7 lift-to-lower adapter synthesizer
                    // (when the shape sits in the currently-supported
                    // subset — see [`Self::synthesize_lift_to_lower_adapter`]
                    // for the covered subspace), or refuses cleanly
                    // naming the wac composition boundary + the
                    // specific shape that isn't wired yet. The wall-6
                    // diagnostic stays intact for shapes the adapter
                    // doesn't yet cover so the next-rung agent has
                    // actionable telemetry.
                    let expected_iface_ty_idx = match &import_entry.ty {
                        ExternType::Instance(idx) => Some(*idx),
                        _ => None,
                    };
                    if let Some(iface_ty_idx) = expected_iface_ty_idx {
                        if let Ok((
                            _,
                            expected_func_ty,
                            expected_local_types,
                            expected_local_to_outer,
                        )) = resolve_interface_func_slot(
                            component,
                            iface_ty_idx,
                            projected_name,
                        )
                        {
                            let local_ref: Option<&[Option<TypeDef>]> =
                                if expected_local_types.is_empty() {
                                    None
                                } else {
                                    Some(&expected_local_types)
                                };
                            if let Ok(expected_sig) = component_func_ty_to_core(
                                component,
                                local_ref,
                                &expected_func_ty,
                            ) {
                                let actual_sig = self.engine.func_type_of(handle);
                                // Sentinel handling: engines whose
                                // introspection can't see a core-func's
                                // signature (JS `WebAssembly.Function`
                                // without the `.type()` accessor —
                                // production Node / Safari / Firefox)
                                // return `FuncType { params: [],
                                // results: [] }` from
                                // [`HostEngine::func_type_of`]. Under
                                // that sentinel we cannot tell whether
                                // the shim's raw LIFT-shaped handle
                                // matches the canon-lower's LOWER shape
                                // by direct comparison — but we can
                                // decide structurally from the CM
                                // spill rules alone, without asking the
                                // engine: LIFT and LOWER core wires
                                // structurally diverge iff the func
                                // spills results through the retptr
                                // rule (LIFT returns `[i32]` retptr,
                                // LOWER accepts `[i32]` trailing param
                                // — different arity), OR any param is
                                // memory-mode (wire agrees but pointer-
                                // target memory differs — silent
                                // read/write against the wrong side
                                // without an adapter). Every other CM
                                // shape shares a byte-identical LIFT
                                // and LOWER wire and the raw handle
                                // is a safe pass-through.  On engines
                                // that DO introspect, honour the direct
                                // comparison as before.
                                let actual_is_unknown = actual_sig.params.is_empty()
                                    && actual_sig.results.is_empty();
                                let any_memmode_param = expected_sig
                                    .param_shapes
                                    .iter()
                                    .any(|s| matches!(s, ValShape::MemoryMode { .. }));
                                let structural_mismatch =
                                    expected_sig.results_spilled || any_memmode_param;
                                let sig_mismatch = if actual_is_unknown {
                                    structural_mismatch
                                } else {
                                    actual_sig != expected_sig.core_ty
                                };
                                if sig_mismatch {
                                    // Wall 7: try to synthesize a
                                    // lift-to-lower adapter for this
                                    // shape. If the adapter walker can
                                    // handle it, the returned
                                    // trampoline handle IS the
                                    // canon-lower's target (same
                                    // ExternBinding::CoreFunc wire the
                                    // sandwich pass-through uses,
                                    // but backed by a synthesized
                                    // trampoline body that bridges
                                    // the two direction-shaped
                                    // memory contexts). If the walker
                                    // refuses (shape not yet in the
                                    // supported subset), fall back to
                                    // the wall-6 refusal below —
                                    // never weaken it.
                                    // Instance arm doesn't have a
                                    // HostCallback-supplied memory_ctx
                                    // (Instance sources carry their
                                    // own memory via the shim's canon
                                    // opts, not via the outer arg's
                                    // slot); the guest side is always
                                    // `opts_derived_memory` — the
                                    // current canon-lower's own
                                    // resolved memory/realloc/encoding.
                                    let guest_ctx = opts_derived_memory;
                                    if let Some(guest_mem) = guest_ctx {
                                        match self.synthesize_lift_to_lower_adapter(
                                            component,
                                            &expected_func_ty,
                                            &expected_local_types,
                                            &expected_local_to_outer,
                                            guest_mem,
                                            handle,
                                            &expected_sig,
                                            shim_outer_opts,
                                            resources,
                                        ) {
                                            Ok(adapter_handle) => {
                                                return Ok(adapter_handle);
                                            }
                                            Err(adapter_err) => {
                                                return Err(RuntimeError::Unsupported(alloc::format!(
                                                    "canon-lower target import \
                                                     '{import_name}' is satisfied through a \
                                                     wac-composed shim whose exported handle \
                                                     for '{projected_name}' has core \
                                                     signature {actual_sig:?} — the lift \
                                                     shape produced on the source side — but \
                                                     the current canon-lower's declared opts \
                                                     + type flatten to {expected_ty:?} — the \
                                                     lower shape. Wall 7's lift-to-lower \
                                                     adapter synthesizer refused this shape: \
                                                     {adapter_err:?}. \
                                                     shim_stored_ft={shim_func_ty:?}",
                                                    expected_ty = expected_sig.core_ty,
                                                )));
                                            }
                                        }
                                    }
                                    return Err(RuntimeError::Unsupported(alloc::format!(
                                        "canon-lower target import \
                                         '{import_name}' is satisfied through a \
                                         wac-composed shim whose exported handle \
                                         for '{projected_name}' has core \
                                         signature {actual_sig:?} — the lift \
                                         shape produced on the source side — but \
                                         the current canon-lower's declared opts \
                                         + type flatten to {expected_ty:?} — the \
                                         lower shape. wasm-cm does not yet \
                                         synthesize a lift-to-lower adapter for \
                                         wac-composed shim hops whose CM \
                                         signature transitively contains a \
                                         memory-mode leaf that spills through the \
                                         retptr rule (Wall 6 follow-up); the \
                                         sandwich (scalar-only) path and the \
                                         fits-in-MAX_FLAT_RESULTS aggregate path \
                                         remain open. Wall 7 adapter synthesis \
                                         refused: the current canon-lower did not \
                                         resolve a guest-side `HostCallbackMemory` \
                                         (no memory/realloc canon opts declared \
                                         and no HostCallback-supplied context) — \
                                         the retptr-protocol adapter needs guest \
                                         memory to write the marshalled result \
                                         into. shim_stored_ft={shim_func_ty:?}",
                                        expected_ty = expected_sig.core_ty,
                                    )));
                                }
                            }
                        }
                    }
                    // Shape matches (or we couldn't compute it — fall
                    // back to the historical short-circuit and let the
                    // downstream bag-of-exports check catch any
                    // residual mismatch with its own diagnostic).
                    return Ok(handle);
                }
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower target import '{import_name}' is satisfied by an \
                     Instance-backed source but the projected export \
                     '{projected_name}' is not bound as an ImportedFunc — the shim's \
                     re-export shape does not match Wall 11's supported arm"
                )));
            }
            Some(RefImportSource::Type { .. }) => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower target import '{import_name}' is satisfied by a Type \
                     ordinal — a type-typed import can never back a canon-lower (which \
                     needs a callable func/instance)"
                )));
            }
            Some(RefImportSource::Func { handle, .. }) => {
                // Wall 11 symmetry: an outer that satisfies a
                // func-typed canon-lower target directly with a
                // FuncHandle can hand that handle through unmodified —
                // the consumer's core-module import wiring uses
                // `ExternBinding::CoreFunc` and the engine links
                // cross-instance without a trampoline.
                return Ok(*handle);
            }
            None => {
                return Err(RuntimeError::UnsatisfiedImport { name: import_name });
            }
        };
        // Compute `func_idx` = ordinal of `projected_name` in the
        // interface's export list. Walk the imported instance type
        // body's decls in wire order and count Export/Func decls.
        let interface_ty_idx = match &import_entry.ty {
            ExternType::Instance(idx) => *idx,
            ExternType::Func(_) => {
                // Func-typed component-level import: there's only one
                // func under the name, so func_idx is always 0.  A
                // bare-func import has no interface local type space
                // beyond the outer component's — pass an empty
                // override so all Refs resolve against `outer`.
                let func_ty = Self::func_type_of_canon_lower_target(component, *func)?;
                let handle = self.mint_host_callback_handle_with_local(
                    component,
                    &func_ty,
                    &[],
                    // Bare-func import: no interface-local type space,
                    // so no local -> outer preimage layer to pass.
                    &[],
                    dispatch,
                    0,
                    num_funcs,
                    resources,
                    opts_derived_memory.or(memory_ctx),
                    callback_handle,
                )?;
                return Ok(handle);
            }
            other => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower target import '{import_name}' has extern-type \
                     {other:?} — only Instance / Func imports are wired"
                )));
            }
        };
        let (func_idx_in_interface, func_ty, local_types, local_to_outer) =
            resolve_interface_func_slot(component, interface_ty_idx, projected_name)?;
        // Wall 11 (provider-side ordering translation): when the
        // HostCallback source carries a `provider_func_names` snapshot
        // (populated at top-level instantiate from the outer
        // component's declared import type), translate the subset-
        // local `func_idx_in_interface` back to the FULL provider's
        // dispatch index by looking up `projected_name`. Without this
        // translation, a nested-component canon-lower whose target
        // interface is a SUBSET of the FULL provider (wac composition
        // pattern) would dispatch to the wrong JS-side switch arm and
        // silently invoke the wrong function — surfacing as a
        // canonical type mismatch at store time.
        //
        // The `num_funcs` bound stays the FULL provider's count (the
        // JS side registered that many slots), so a lookup miss
        // downgrades to a clean synth-time refusal rather than
        // silently indexing into the wrong slot.
        //
        // On empty `provider_func_names` (Wall 5 stub, pre-Wall-11
        // fixtures), pass the subset-local slot through unchanged —
        // that preserves the pre-Wall-11 wire for HostCallback
        // sources whose provider ordering was never snapshotted (the
        // subset-vs-full mismatch does not surface without wac
        // composition producing subsets in the first place).
        let dispatch_func_idx = if provider_func_names.is_empty() {
            func_idx_in_interface
        } else {
            match provider_func_names
                .iter()
                .position(|n| n == projected_name)
            {
                Some(idx) => {
                    #[allow(clippy::cast_possible_truncation)]
                    let idx_u32 = idx as u32;
                    idx_u32
                }
                None => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "canon-lower target func '{projected_name}' (interface \
                         '{import_name}', subset-local func_slot={func_idx_in_interface}) \
                         does not appear in the FULL provider's declared function name \
                         list ({provider_names:?}) — the wac composition satisfies this \
                         nested import from a HostCallback whose registered ordering has \
                         no entry with that name. The provider's WIT registration must \
                         cover every func any downstream subset references (Wall 11 \
                         provider-side ordering translation).",
                        provider_names = &*provider_func_names,
                    )));
                }
            }
        };
        let handle = self.mint_host_callback_handle_with_local(
            component,
            &func_ty,
            &local_types,
            // Wall 20: thread the per-local-slot outer TypeIdx
            // preimage through so the trampoline's ResourceCtx can
            // resolve interface-local resource Refs (e.g. an
            // `own<TypeIdx(0)>` returned by
            // `host:onnx-runtime/runtime.session.load` whose local
            // slot 0 is an abstract `type (sub resource)` export)
            // via [`marshal::resolve_resource_id_local`]'s
            // outer-preimage fallback.
            &local_to_outer,
            dispatch,
            dispatch_func_idx,
            num_funcs,
            resources,
            opts_derived_memory.or(memory_ctx),
            callback_handle,
        )?;
        Ok(handle)
    }

    /// Materialise the runtime [`FuncType`] for a canon-lower target
    /// whose extern-type is a bare `Func`. Consulted from
    /// [`Self::synthesize_canon_lower_func`] when the import is func-
    /// typed (not instance-typed) — the FuncIdx points directly at the
    /// imported func, so we just walk `component.funcs[func]` to its
    /// aliased func-type.
    fn func_type_of_canon_lower_target(
        component: &Component,
        func: wasmcm_ir::FuncIdx,
    ) -> Result<wasmcm_ir::FuncType, RuntimeError> {
        // The func's slot in `component.funcs` was introduced by an
        // Import (see the discriminant in synthesize_canon_lower_func's
        // caller); the import declared it with an ExternType::Func
        // whose TypeIdx points at a TypeDef::Func body. Chase that.
        let entry = component.funcs.get(func.0 as usize).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "canon-lower func-idx #{fx} is outside the component-func space",
                fx = func.0,
            ))
        })?;
        let import_ordinal = match entry.origin {
            Origin::Import(k) => k,
            other => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower target func origin {other:?} but func-typed import \
                     resolution expected Import"
                )));
            }
        };
        let import = component
            .imports
            .get(import_ordinal as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported("canon-lower target import ordinal out of range".into())
            })?;
        let ExternType::Func(type_idx) = &import.ty else {
            return Err(RuntimeError::Unsupported(
                "canon-lower target import is not func-typed".into(),
            ));
        };
        let ty = resolve_type_def(component, *type_idx)
            .and_then(|td| match td {
                TypeDef::Func(f) => Some(f.clone()),
                _ => None,
            })
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "canon-lower target import's type-idx does not resolve to a func \
                     type"
                        .into(),
                )
            })?;
        Ok(ty)
    }

    /// Shared tail of [`Self::synthesize_canon_lower_func`]: construct
    /// the trampoline closure + register it with the engine to get a
    /// callback-backed [`FuncHandle`].
    ///
    /// Holdout-3 widening: the trampoline now handles aggregate
    /// signatures whose transitive flat form is memory-free (records
    /// / tuples / variants / options / results / enums / flags / own
    /// / borrow over scalar or nested-flat leaves).  Each such shape
    /// is classified at synthesis time via [`val_shape_of`] and lifted
    /// / lowered at call time through
    /// [`crate::marshal::lift_flat_component_value_memfree`] /
    /// [`crate::marshal::lower_flat_component_value_memfree`], which
    /// reuse the same canonical helpers as the outer
    /// [`RuntimeInstance::call_export_core`] path.
    ///
    /// Shapes that require guest memory or the target's realloc — any
    /// signature transitively containing `string` or `list<T>` —
    /// still refuse at synthesis time.  The
    /// [`wasmcm_host_api::HostFuncCallback`] surface carries no engine
    /// handle, so there is no in-callback path to
    /// `engine.memory_read` / `memory_write` / drive
    /// `cabi_realloc`.  Closing that gap requires threading an
    /// `Arc<dyn HostEngine + Send + Sync + 'static>` (plus late-bound
    /// memory + realloc lookups) through the trampoline capture — a
    /// wider refactor than this holdout scopes.
    #[allow(clippy::too_many_arguments)]
    fn mint_host_callback_handle_with_local(
        &mut self,
        component: &Arc<Component>,
        func_ty: &wasmcm_ir::FuncType,
        local_types: &[Option<TypeDef>],
        // Wall 20: per-local-slot outer [`TypeIdx`] preimage (from
        // [`resolve_interface_func_slot`]). Threaded into the
        // trampoline's [`marshal::ResourceCtx::local_to_outer_res`] so
        // `own` / `borrow` arms of the walker can resolve interface-
        // local resource Refs — in particular the abstract
        // `type (sub resource)` local slots (whose body is `None`)
        // whose concrete outer counterpart lives at an
        // `Alias::InstanceExport { sort: Type, instance: <iface>, name }`
        // slot in the enclosing component's `types_by_idx`. Without
        // this the trampoline's `store_value_at_dyn` for an
        // `own<TypeIdx(0)>` result (e.g. `host:onnx-runtime`'s
        // `runtime.session.load -> own<session>`) surfaces as
        // `UnknownResourceType { type_idx: TypeIdx(0) }` because the
        // outer's `type_idx_to_id` has no entry at outer TypeIdx 0.
        // Symmetric to the wall-7 `synthesize_lift_to_lower_adapter`
        // threading landed at wall 12.
        local_to_outer_res: &[Option<TypeIdx>],
        dispatch: HostCallbackDispatch,
        func_idx_in_interface: u32,
        num_funcs: u32,
        resources: &InstanceResources,
        // Holdout-3 memory-mode follow-up: caller threads through an
        // optional `HostCallbackMemory` so a memory-mode trampoline
        // (`string` / `list<T>` in the flat signature) can reach
        // guest memory + cabi_realloc at dispatch time.  Consumed
        // below: if any param / result classifies to
        // `ValShape::MemoryMode` we delegate to
        // [`Self::mint_host_callback_handle_memfull`], which routes
        // the callback through the widened
        // [`wasmcm_host_api::create_host_func_ext`] surface.
        memory_ctx: Option<HostCallbackMemory>,
        // M12e-beta.3: caller threads through the resolved
        // `opts.callback` [`FuncHandle`] (if the CM `canon lower`
        // declared one). When set, the mint tail routes through
        // [`Self::mint_host_callback_handle_async`] so the trampoline
        // body fires the callback via `engine.call` on completion of
        // the underlying host dispatch — no host cooperation needed.
        callback_handle: Option<FuncHandle>,
    ) -> Result<FuncHandle, RuntimeError> {
        // Wire-time bounds check — the interface's declared func slot
        // count MUST accommodate this index. Fail here rather than at
        // per-call time so a misconfigured HostCallback never survives
        // instantiation.
        if func_idx_in_interface >= num_funcs {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "canon-lower target func_idx={func_idx_in_interface} exceeds the \
                 HostCallback's declared num_funcs={num_funcs}"
            )));
        }
        // Build the wasmcm-host-api core FuncType from the CM func
        // signature.  Aggregate types transitively containing
        // `string` / `list<T>` route through
        // [`Self::mint_host_callback_handle_memfull`] (see the
        // memory-mode holdout-3 follow-up).  The returned
        // [`LowerCoreSignature`] already applies the canonical
        // `flatten_functype(opts, ft, 'lower')` spill rules — a
        // memory-mode-classified result whose flat form exceeds
        // `MAX_FLAT_RESULTS` has been moved off the wire and reported
        // through a trailing `i32` retptr on `core_ty.params`.
        let local_types_opt: Option<&[Option<TypeDef>]> =
            if local_types.is_empty() { None } else { Some(local_types) };
        let LowerCoreSignature {
            core_ty,
            param_shapes,
            result_shape,
            params_spilled,
            results_spilled,
        } = component_func_ty_to_core(component, local_types_opt, func_ty)?;
        // M12e-beta.3 async-callback dispatch: if the canon-lower
        // declared `opts.callback = Some(F)`, route through the
        // async-callback path — the trampoline body fires the
        // resolved callback [`FuncHandle`] via `engine.call` on
        // completion of the underlying host dispatch. The routing
        // supersedes the memory-mode / scalar split below because
        // the async path uses the widened
        // [`wasmcm_host_api::create_host_func_async`] engine surface
        // (which passes `&dyn HostEngine` in) and layers callback
        // firing on top of whichever shape the trampoline body
        // needs. For the initial landing we only wire the scalar-
        // signature async trampoline; memory-mode + async is
        // deferred alongside a broader canon-async body walker.
        if let Some(cb_handle) = callback_handle {
            let needs_memory = any_shape_needs_memory(
                param_shapes.iter().chain(result_shape.iter()),
            );
            if needs_memory || params_spilled || results_spilled {
                return Err(RuntimeError::Unsupported(
                    "canon-lower with opts.callback = Some(_) contains a memory-mode \
                     leaf or a params/results-spill retptr in its signature — the async + \
                     memory-mode / retptr combination is deferred; the async trampoline \
                     currently supports only signatures that classify to scalar / \
                     memfree-aggregate shapes without spilling"
                        .into(),
                ));
            }
            return self.mint_host_callback_handle_async(
                core_ty,
                param_shapes,
                result_shape,
                dispatch,
                func_idx_in_interface,
                resources,
                component,
                local_types,
                local_to_outer_res,
                cb_handle,
            );
        }
        // Holdout-3 memory-mode dispatch: if any param / result
        // classifies to `ValShape::MemoryMode`, OR the canon-lower
        // spill rule moved results off the flat wire onto a retptr,
        // OR the params-side flat form exceeds `MAX_FLAT_PARAMS`, the
        // trampoline needs engine + memory + realloc at call time.
        // Delegate to the ext-callback path when a
        // `HostCallbackMemory` is available, otherwise refuse cleanly
        // with a diagnostic naming the offending leaf / spill.
        let needs_memory = any_shape_needs_memory(
            param_shapes.iter().chain(result_shape.iter()),
        );
        if needs_memory || params_spilled || results_spilled {
            let Some(mem_ctx) = memory_ctx else {
                let offender_desc: String = if params_spilled {
                    "params flat sequence exceeds MAX_FLAT_PARAMS — the \
                     canon-lower spill rule collapses all params into a single \
                     i32 retptr into guest memory".to_string()
                } else if results_spilled {
                    "results flat sequence exceeds MAX_FLAT_RESULTS — the \
                     canon-lower spill rule appends a synthetic i32 retptr to \
                     params and writes results into guest memory".to_string()
                } else {
                    let offender = param_shapes
                        .iter()
                        .chain(result_shape.iter())
                        .find(|s| matches!(s, ValShape::MemoryMode { .. }))
                        .expect("needs_memory implies at least one memory-mode shape");
                    alloc::format!("memory-mode leaf: {offender:?}")
                };
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower trampoline signature needs guest-memory + realloc \
                     access ({offender_desc}) but the satisfying \
                     `ImportedInstance::HostCallback` slot did not supply a \
                     `HostCallbackMemory` context — populate the `memory` field \
                     with `Some(HostCallbackMemory {{ memory, realloc, \
                     string_encoding }})` to enable the memory-mode / retptr \
                     trampoline path (holdout-3 memory-mode follow-up + M7 wall \
                     #1 retptr protocol)"
                )));
            };
            // M15.7d: hand the raw CM ValTypes down so the
            // params-spill path can walk the guest-memory tuple layout
            // via `load_value_at_dyn` at synth-computed offsets.
            let param_types: Vec<ValType> =
                func_ty.params.iter().map(|(_, vt)| vt.clone()).collect();
            return self.mint_host_callback_handle_memfull(
                component,
                func_ty,
                core_ty,
                param_shapes,
                &param_types,
                result_shape,
                dispatch,
                func_idx_in_interface,
                resources,
                local_types,
                local_to_outer_res,
                mem_ctx,
                params_spilled,
                results_spilled,
            );
        }
        let param_flat_lens: Vec<usize> = param_shapes
            .iter()
            .map(|s| match s {
                ValShape::Scalar(_) => 1,
                ValShape::Aggregate { flat, .. } => flat.len(),
                ValShape::MemoryMode { flat, .. } => flat.len(),
            })
            .collect();
        let expected_arg_count: usize = param_flat_lens.iter().sum();
        let result_flat_len: usize = match &result_shape {
            None => 0,
            Some(ValShape::Scalar(_)) => 1,
            Some(ValShape::Aggregate { flat, .. }) => flat.len(),
            Some(ValShape::MemoryMode { flat, .. }) => flat.len(),
        };
        // R3-Lower B1.2 (ADR-009 Phase 2): try to precompile a marshal
        // plan for this trampoline's func signature. When the plan
        // builds, the closure body swaps
        // `marshal::lift_flat_component_value_memfree` /
        // `marshal::lower_flat_component_value_memfree` for
        // `plan::lift_params_via_plan` / `plan::lower_result_via_plan`
        // — a linear op-tape walk rather than a recursive tree walk.
        //
        // Honors `self.plan_enabled` so bench harnesses can isolate the
        // plan's contribution via [`Self::set_marshal_plan_enabled`].
        //
        // Plan-build errors (broken IR) fold to `None` so the
        // interpreter path stays authoritative — mirroring the export
        // path's policy at `bind_local_export`.
        //
        // R3-Lower G7 (2026-08-13): route through the local_types-aware
        // [`plan::MarshalPlan::try_build_with_local`] so aggregate Refs
        // whose `TypeIdx` addresses the interface-local type space
        // resolve against the interface's local slots before falling
        // through to `component.types_by_idx`. Phase 2 also threads
        // `local_to_outer_res` + `resources` so `own<T>` / `borrow<T>`
        // targets addressing local slots get their `ResourceId`
        // resolved at build time (via `resolve_local_own_borrow_id`)
        // and baked into `LeafKind::OwnById` / `LeafKind::BorrowById`
        // (executor uses `wire_of_by_id_pub` / `adopt_wire_handle_by_id_pub`,
        // bypassing `type_idx_to_id`).
        //
        // See `docs/wasmcm-interpreter-replacement-plan.md` §5.5.3.
        let local_types_for_plan: Option<&[Option<TypeDef>]> = if local_types.is_empty() {
            None
        } else {
            Some(local_types)
        };
        let local_to_outer_res_for_plan: Option<&[Option<TypeIdx>]> =
            if local_to_outer_res.is_empty() {
                None
            } else {
                Some(local_to_outer_res)
            };
        let marshal_plan: Option<Arc<plan::MarshalPlan>> = if self.plan_enabled {
            plan::MarshalPlan::try_build_with_local(
                component,
                func_ty,
                local_types_for_plan,
                local_to_outer_res_for_plan,
                Some(resources),
            )
            .unwrap_or(None)
            .map(Arc::new)
        } else {
            None
        };
        // R3-Lower B1.2: capture the shared runtime-scoped counters
        // (fast-path vs interpreter-fallback). These bump per call from
        // inside the `'static` trampoline closure, so an `Arc<Atomic*>`
        // is the natural shape — the counter view is owned by the
        // runtime and every trampoline this mint pass produces shares
        // the same handle. See the field docstrings on
        // [`Runtime::trampoline_plan_used_count`] for the observability
        // contract.
        let plan_used_counter: Arc<AtomicUsize> = Arc::clone(&self.trampoline_plan_used_count);
        let plan_fallback_counter: Arc<AtomicUsize> =
            Arc::clone(&self.trampoline_plan_fallback_count);
        // Capture what the trampoline needs at call time.
        let dispatch_captured = dispatch;
        let resources_captured = resources.clone();
        let component_captured: Arc<Component> = Arc::clone(component);
        let param_shapes_captured = param_shapes;
        let result_shape_captured = result_shape;
        let param_flat_lens_captured = param_flat_lens;
        let marshal_plan_captured = marshal_plan;
        // Snapshot the interface-local type-space override so the
        // trampoline can resolve local Refs at call time.  Cloned into
        // an owned Vec because the closure is `'static`.
        let local_types_captured: Vec<Option<TypeDef>> = local_types.to_vec();
        // Wall 20: snapshot the local -> outer TypeIdx preimage
        // mapping alongside `local_types_captured`. See the docstring
        // on the enclosing method's `local_to_outer_res` param for
        // why this is required for `own` / `borrow` arms of the
        // walker to resolve interface-local resource Refs whose local
        // body is an abstract `type (sub resource)` slot (None).
        let local_to_outer_res_captured: Vec<Option<TypeIdx>> = local_to_outer_res.to_vec();
        let callback: HostFuncCallback = alloc::sync::Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                if args.len() != expected_arg_count {
                    return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm canon-lower trampoline: expected {expected_arg_count} flat \
                         args, got {n}",
                        n = args.len(),
                    )));
                }
                let l2o_ref: Option<&[Option<TypeIdx>]> =
                    if local_to_outer_res_captured.is_empty() {
                        None
                    } else {
                        Some(&local_to_outer_res_captured)
                    };
                // R3-Lower B1.2 (ADR-009 Phase 2) fast path — when
                // `MarshalPlan::try_build` accepted this trampoline's
                // signature at mint time, drive the flat wire through
                // the precompiled leaf-op tape instead of the
                // interpreter's recursive tree walk. Byte-identical
                // result to the fallback path below (proven by the
                // `lower ∘ lift_params_via_plan = identity` and
                // `lift ∘ lower_result_via_plan = identity` round-trip
                // tests in `plan::tests`); the win is a shorter
                // per-call code path (no recursive `flatten_vt`, no
                // per-label String allocation, no `CoreValue -> Value`
                // intermediate Vec, no `resolve_type_def` walk).
                //
                // Wall 27 discipline: the plan helpers acquire the
                // resource registry lock only inside a single leaf
                // op (`own` / `borrow`) via `ResourceCtx::with_registry`
                // — the same locking discipline as the fallback
                // walker. No wasmcm-owned guard survives across the
                // JS host dispatch between `lift_params_via_plan` and
                // `lower_result_via_plan`. See `plan.rs` module doc
                // and the wall-27 comment on `lift_params_via_plan`.
                if let Some(plan) = &marshal_plan_captured {
                    plan_used_counter.fetch_add(1, Ordering::Relaxed);
                    let cm_args: Vec<ComponentValue> = {
                        let mut resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: l2o_ref,
                        };
                        plan::lift_params_via_plan(plan, args, &mut resources_ctx).map_err(
                            |e| {
                                wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline: \
                                     lift_params_via_plan: {e:?}"
                                ))
                            },
                        )?
                    };
                    let cm_out = (dispatch_captured)(func_idx_in_interface, &cm_args)
                        .map_err(|e| {
                            wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                                alloc::format!(
                                    "wasmcm HostCallback dispatch \
                                     (func_idx={func_idx_in_interface}) trapped: {e}",
                                ),
                            ))
                        })?;
                    let out = match (&result_shape_captured, cm_out.len()) {
                        (None, 0) => Vec::new(),
                        (Some(_), 1) => {
                            let mut resources_ctx = marshal::ResourceCtx {
                                resources: &resources_captured,
                                local_to_outer_res: l2o_ref,
                            };
                            let cvs = plan::lower_result_via_plan(
                                plan,
                                &cm_out[0],
                                &mut resources_ctx,
                            )
                            .map_err(|e| {
                                wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline: \
                                     lower_result_via_plan: {e:?}"
                                ))
                            })?;
                            if cvs.len() != result_flat_len {
                                return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline (plan): lowered result \
                                     produced {n} flat slots but the interface declares \
                                     {result_flat_len}",
                                    n = cvs.len(),
                                )));
                            }
                            cvs
                        }
                        (None, n) => {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (plan): interface declared \
                                 no result but dispatcher returned {n} values",
                            )));
                        }
                        (Some(_), n) => {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (plan): interface declared \
                                 one result but dispatcher returned {n} values",
                            )));
                        }
                    };
                    return Ok(out);
                }
                // Interpreter fallback path — no plan for this shape
                // (or `set_marshal_plan_enabled(false)` was in force at
                // mint time). Bumps the fallback counter so the two
                // counters together account for every `with_local`
                // trampoline invocation.
                plan_fallback_counter.fetch_add(1, Ordering::Relaxed);
                // Lift each param off the flat wire.  Scalars still
                // ride the historical fast path; aggregates recurse
                // through the memory-free walker in `marshal`.
                //
                // Wall 27: the walker's leaf handle ops go through
                // `ResourceCtx::with_registry` which locks and drops
                // the guard in one call — no wasmcm-owned guard is
                // ever held across `engine.call`, so a JSPI-parked
                // outer activation can safely be re-entered by a
                // fresh `dispatch-host-callback` firing this same
                // trampoline body. See the type-level doc on
                // `marshal::ResourceCtx` for the invariant.
                let cm_args: Vec<ComponentValue> = {
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    let mut out: Vec<ComponentValue> =
                        Vec::with_capacity(param_shapes_captured.len());
                    let mut off = 0usize;
                    for (shape_index, (shape, slot_count)) in param_shapes_captured
                        .iter()
                        .zip(param_flat_lens_captured.iter())
                        .enumerate()
                    {
                        match shape {
                            ValShape::Scalar(k) => {
                                out.push(
                                    scalar_value_to_component(args[off], *k)
                                        .map_err(wasmcm_host_api::Error::Invalid)?,
                                );
                            }
                            ValShape::Aggregate { vt, .. } => {
                                let slice = &args[off..off + *slot_count];
                                let core_vals = marshal::from_host_values(slice).map_err(
                                    |e| {
                                        wasmcm_host_api::Error::Invalid(alloc::format!(
                                            "wasmcm canon-lower trampoline: \
                                             from_host_values: {e}"
                                        ))
                                    },
                                )?;
                                let mut cursor = 0usize;
                                let local_ref: Option<&[Option<TypeDef>]> =
                                    if local_types_captured.is_empty() {
                                        None
                                    } else {
                                        Some(&local_types_captured)
                                    };
                                let v = marshal::lift_flat_component_value_memfree(
                                    &component_captured,
                                    local_ref,
                                    vt,
                                    &core_vals,
                                    &mut cursor,
                                    &mut resources_ctx,
                                )
                                .map_err(|e| {
                                    wasmcm_host_api::Error::Invalid(alloc::format!(
                                        "wasmcm canon-lower trampoline: lift aggregate: {e}"
                                    ))
                                })?;
                                out.push(v);
                            }
                            ValShape::MemoryMode { .. } => {
                                // Wall 27 diagnostic (docs/wall-27-
                                // investigation.md): the routing check
                                // at mint_host_callback_handle_with_
                                // local is supposed to divert to
                                // mint_host_callback_handle_memfull
                                // before this closure is built. If we
                                // reach here, some caller bypassed the
                                // gate — surface WHAT reached us so
                                // the next session can trace the
                                // bypassing caller from the shape.
                                //
                                // Was `unreachable!()`; that lowers to
                                // wasm `unreachable` on wasm32 with
                                // panic messages stripped, so the JS
                                // side saw only "unreachable". A typed
                                // Trap::Other carries the message
                                // string through the transport intact.
                                return Err(wasmcm_host_api::Error::Trap(
                                    wasmcm_host_api::TrapCode::Other(alloc::format!(
                                        "wall27 routing miss (memfree dispatch, func_idx={}): \
                                         MemoryMode param at shape_index={}, shape={:?}; \
                                         all_param_shapes={:?}; result_shape={:?}",
                                        func_idx_in_interface,
                                        shape_index,
                                        shape,
                                        param_shapes_captured,
                                        result_shape_captured,
                                    )),
                                ));
                            }
                        }
                        off += *slot_count;
                    }
                    out
                };
                let cm_out = (dispatch_captured)(func_idx_in_interface, &cm_args).map_err(
                    |e| wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!(
                            "wasmcm HostCallback dispatch (func_idx={func_idx_in_interface}) trapped: {e}",
                        ),
                    )),
                )?;
                // Lower the result back onto the flat wire.
                let out = match (&result_shape_captured, cm_out.len()) {
                    (None, 0) => Vec::new(),
                    (Some(ValShape::Scalar(k)), 1) => {
                        let v = component_value_to_scalar(&cm_out[0], *k)
                            .map_err(wasmcm_host_api::Error::Invalid)?;
                        alloc::vec![v]
                    }
                    (Some(ValShape::Aggregate { vt, .. }), 1) => {
                        // Wall 27: build the ctx unguarded — leaf ops
                        // lock briefly via `with_registry`.
                        let mut resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: l2o_ref,
                        };
                        let local_ref: Option<&[Option<TypeDef>]> =
                            if local_types_captured.is_empty() {
                                None
                            } else {
                                Some(&local_types_captured)
                            };
                        let cvs = marshal::lower_flat_component_value_memfree(
                            &component_captured,
                            local_ref,
                            vt,
                            &cm_out[0],
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline: lower aggregate: {e}"
                            ))
                        })?;
                        if cvs.len() != result_flat_len {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline: lowered aggregate produced \
                                 {n} flat slots but the interface declares {result_flat_len}",
                                n = cvs.len(),
                            )));
                        }
                        marshal::to_host_values(cvs)
                    }
                    (None, n) => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline: interface declared no result but \
                             dispatcher returned {n} values",
                        )));
                    }
                    (Some(_), n) => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline: interface declared one result but \
                             dispatcher returned {n} values",
                        )));
                    }
                };
                Ok(out)
            },
        );
        // Wall-27b two-tier dispatch: this trampoline body reaches
        // `engine.call(local_ref, args)` (below) to invoke the
        // resolved local func, which for a canon-lower over a
        // wit-component:shim.indirect-* import walks through to a
        // suspending host-call (e.g. wasi:random/random →
        // wasmos:host/primitives). Mint via the SUSPENDING variant
        // so the host installs a suspender-carrying dispatch entry
        // (WebAssembly.promising on JSPI). Non-JSPI hosts default
        // to the sync mint — the wasm frame doesn't yield anyway.
        let handle = self
            .engine
            .create_host_func_suspending(core_ty, callback)
            .map_err(RuntimeError::Engine)?;
        Ok(handle)
    }

    /// Widened counterpart to
    /// [`Self::mint_host_callback_handle_with_local`] — used when the
    /// signature classifies at least one param / result to
    /// [`ValShape::MemoryMode`] (`string`, `list<T>`, or nested
    /// aggregate), or when the canon-lower spill rules move params /
    /// results onto a retptr into guest memory.  Threads engine +
    /// memory + realloc through the widened [`HostFuncCallbackExt`]
    /// surface so the closure body can dereference `(ptr, len)`
    /// pairs / retptr addresses against guest memory + drive
    /// `cabi_realloc` for outbound lowers.
    ///
    /// M7 wall #1: when `results_spilled` is true, the incoming
    /// `core_ty` already lists a trailing `i32` retptr on `params`
    /// (per `flatten_functype(opts, ft, 'lower')` in
    /// `CanonicalABI.md`). The trampoline body reads that pointer off
    /// the last flat slot and, after the host dispatch returns the
    /// CM-level [`ComponentValue`], calls
    /// [`marshal::store_value_at_dyn`] to write it into guest memory
    /// at that address; the core return list is empty. When
    /// `params_spilled` is true (all params collapse to a single
    /// `[i32]` retptr into a tuple in guest memory), the current
    /// walker refuses cleanly — that case has not tripped in any live
    /// probe yet.
    /// Wall 7 (lift-to-lower adapter): synthesize a bridge trampoline
    /// for a canon-lower whose target is a wac-composed shim's
    /// re-exported handle carrying the LIFT-shape core signature —
    /// the wall-6 shape check flags the divergence and delegates
    /// here.
    ///
    /// # Adapter model
    ///
    /// The `wit-bindgen 0.36+` shim-component pattern satisfies its
    /// `import-func-<name>` import from the outer component's own
    /// `canon lift core_func ty (memory M realloc R string-encoding E)`
    /// — the underlying core func lives in the OUTER's core instance
    /// and reads/writes its memory-mode params + results through the
    /// OUTER's (memory M, realloc R, string-encoding E) canon-opt
    /// bag. The shim re-exports that raw handle unchanged; when a
    /// downstream component canon-lowers the same interface func
    /// (with its own guest-side memory / realloc / encoding opts)
    /// the two directions' flat forms diverge whenever the CM
    /// signature spills through the retptr rule:
    ///
    ///   LIFT  : `flatten_functype(outer_opts, ty, 'lift')`
    ///           — results-spill = single i32 RETURN (retptr into
    ///           OUTER's memory).
    ///   LOWER : `flatten_functype(guest_opts, ty, 'lower')`
    ///           — results-spill = trailing i32 PARAM (retptr into
    ///           GUEST's memory).
    ///
    /// The adapter's wire is the LOWER shape (that's what the caller
    /// hands over to `synthesize_canon_lower_func`'s consumer). At
    /// call time the trampoline body:
    ///   1. Carves the LOWER's trailing retptr (guest side) off the
    ///      wire when results are spilled.
    ///   2. Passes the scalar / non-memory-mode / non-spilled param
    ///      slots through unchanged to the shim's raw handle. (The
    ///      lift-shape wire for the same subset is byte-identical to
    ///      the lower-shape wire — memory-mode / spilled-param
    ///      shapes reach across different memories and are refused
    ///      up front; see the coverage table below.)
    ///   3. Invokes the shim's raw handle via `engine.call`. The
    ///      return values are the LIFT-shape flat form: either the
    ///      direct scalar / aggregate flat values (when results
    ///      don't spill on the lift side) or a single i32 retptr
    ///      into OUTER's memory (when they do).
    ///   4. Materialises the CM result:
    ///      - non-spilled: consumes the lift-shape flat return
    ///        directly.
    ///      - spilled: `load_value_at_dyn(engine, outer_opts.memory,
    ///        retptr_outer, outer_opts.string_encoding)` walks the
    ///        canonical-ABI layout in OUTER's memory into a
    ///        [`ComponentValue`].
    ///   5. Stores the CM result on the LOWER side:
    ///      - non-spilled: lowers to the lower-shape flat return.
    ///      - spilled: `store_value_at_dyn(engine, guest_opts.memory,
    ///        retptr_guest, guest_opts.realloc,
    ///        guest_opts.string_encoding)` writes the canonical-ABI
    ///        layout into GUEST's memory at the caller-supplied
    ///        retptr; the flat return is empty.
    ///
    /// # Coverage
    ///
    /// This landing implements the shape space required by the
    /// cognition inflect-adopt fixture's `wasi:cli/environment.get-
    /// environment: func() -> list<tuple<string, string>>` re-export
    /// and its wac-composed neighbours:
    ///
    /// | Params                              | Results                                | Handled? |
    /// | ----------------------------------- | -------------------------------------- | -------- |
    /// | none / scalar-only, not spilled     | memory-mode, results-spilled           | YES (fast path — LIFT wire byte-identical to LOWER wire; retptr bridge on the result side) |
    /// | memory-mode leaves, not spilled     | any (spilled or not)                   | YES (slow path — per-param `lift_flat_component_value_memfull(guest_opts)` + `lower_flat_component_value_memfull(outer_opts)`) |
    /// | any, not spilled                    | scalar / memfree-aggregate not spilled | YES (fast path — pure pass-through; wall-6 check would have already passed for this branch, but the trampoline is a byte-identical identity function) |
    /// | params-spilled                      | any                                    | REFUSED  |
    ///
    /// The refused params-spilled shape needs a per-param walker
    /// driven off a retptr into a tuple in memory (rather than off
    /// the flat wire) — the same primitives, but no live probe
    /// currently presses on it. Refuses cleanly at synth time with
    /// a shape-naming diagnostic rather than materialising an
    /// untested bridge body.
    ///
    /// # Errors
    ///
    /// Returns [`RuntimeError::Unsupported`] naming the specific
    /// shape that isn't covered so the caller can layer the wall-6
    /// diagnostic on top with actionable telemetry.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn synthesize_lift_to_lower_adapter(
        &mut self,
        component: &Arc<Component>,
        // The CM func type declared by the interface — the "true"
        // shape both LIFT and LOWER flatten from. Read to snapshot
        // per-param `ValType`s that drive the memfull lift/lower
        // walker in the memory-mode-params path (each param's
        // ValType lets `lift_flat_component_value_memfull` /
        // `lower_flat_component_value_memfull` walk the canonical
        // aggregate tree the same way `resolve_interface_func_slot`
        // + `component_func_ty_to_core` did at synth time).
        func_ty: &wasmcm_ir::FuncType,
        // Interface-local type overrides (from
        // [`resolve_interface_func_slot`]) so `ValType::Ref(TypeIdx)`
        // payloads resolve against the interface body's own type
        // space rather than the enclosing component's.
        local_types: &[Option<TypeDef>],
        // Wall 12: per-local-slot outer [`TypeIdx`] preimage (from
        // [`resolve_interface_func_slot`]). Threaded into the
        // trampoline's [`marshal::ResourceCtx::local_to_outer_res`]
        // so `own` / `borrow` arms of the walker resolve
        // interface-local resource Refs to the outer's
        // `type_idx_to_id` mapping — in particular the abstract
        // `type (sub resource)` local slots (which land at `None`)
        // whose concrete outer counterpart lives at an
        // `Alias::InstanceExport { sort: Type, instance: <iface>, name }`
        // slot in the enclosing component's `types_by_idx`.
        local_to_outer_res: &[Option<TypeIdx>],
        // Guest-side canon opts (the current canon-lower's own
        // `(memory M) (realloc R) string-encoding=E`). Used to WRITE
        // the marshalled result into guest memory at the caller-
        // supplied retptr (and, in a future extension, to READ
        // memory-mode params off the guest side).
        guest_opts: HostCallbackMemory,
        // The shim's raw handle. Its core signature is the LIFT
        // flat form (per the wall-6 check that landed us here);
        // invoked via `engine.call` from inside the trampoline body.
        shim_handle: FuncHandle,
        // The LOWER shape we've already computed for the wall-6
        // check — reused so the trampoline's wire signature comes
        // straight off it (with `param_shapes` / `result_shape` /
        // spill flags telling the body how to carve args + emit
        // results).
        expected_sig: &LowerCoreSignature,
        // Outer canon-lift opts, threaded through the shim's
        // [`ImportedFuncBinding.local`] (see the Wall 11 landing).
        // Required whenever the adapter needs to touch OUTER memory
        // — either the LIFT-side results-spill retptr (READ from
        // OUTER memory at the shim's returned pointer) or the
        // memory-mode-params path (WRITE into OUTER memory via
        // realloc to place the marshalled arg where the shim's raw
        // handle expects it). `None` means the outer's fixture
        // didn't materialise resolvable canon opts (M4 Wall-5
        // shape) — in every case where the adapter is actually
        // needed (spilled result OR memory-mode params), this
        // refuses cleanly at synth time.
        outer_opts: Option<ResolvedCanonOpts>,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        // Coverage check: bail out early on shapes the walker
        // doesn't yet materialise. Each refusal names the specific
        // shape so the wall-6 layered diagnostic passes actionable
        // telemetry through.
        if expected_sig.params_spilled {
            return Err(RuntimeError::Unsupported(
                "params flat sequence exceeds MAX_FLAT_PARAMS — the LOWER-side \
                 retptr points into GUEST memory but the LIFT-side retptr the \
                 shim's raw handle expects points into OUTER memory; \
                 marshalling the params-tuple across the two memories needs a \
                 full load-then-store walker driven off the CM types — same \
                 primitives as the results path this walker implements, but \
                 not yet wired (no live probe currently presses on the \
                 spilled-params shape at a wac-composed shim boundary)"
                    .into(),
            ));
        }
        // Whether any memory-mode leaf shows up in the params. The
        // memfull lift/lower walker handles scalar params too (falls
        // through to `flat_lift` / `scalar_lower`); this flag drives
        // the extra OUTER-side realloc requirement + selects the fast-
        // path pass-through when it's false (byte-identical LIFT and
        // LOWER flat wire, no per-param marshalling needed).
        let any_memmode_param = expected_sig
            .param_shapes
            .iter()
            .any(|s| matches!(s, ValShape::MemoryMode { .. }));
        // OUTER opts are required whenever we need to touch OUTER
        // memory — the LIFT results-spill path (read from OUTER memory
        // at the shim's returned retptr) OR the memory-mode-params
        // path (write into OUTER memory via `realloc` to place each
        // memory-mode arg where the shim's raw handle expects it).
        let need_outer_read = expected_sig.results_spilled;
        let need_outer_write = any_memmode_param;
        let outer_ctx: Option<OuterCtx> = if need_outer_read || need_outer_write {
            let Some(outer_opts) = outer_opts else {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "the LIFT side requires OUTER memory (results_spilled={rs}, \
                     any_memmode_param={mp}), but the shim's \
                     `ImportedFuncBinding.local` did not carry resolvable \
                     canon opts (M4 Wall-5 shape / concurrent Wall 11 \
                     opts-threading didn't populate the arm) — the adapter \
                     needs OUTER's memory + string-encoding (+ realloc when \
                     memory-mode params are present) to marshal across",
                    rs = need_outer_read,
                    mp = need_outer_write,
                )));
            };
            let Some(mem) = outer_opts.memory else {
                return Err(RuntimeError::Unsupported(
                    "OUTER canon-lift opts declare no `(memory M)` opt but the \
                     adapter needs to touch OUTER memory (result retptr and/or \
                     memory-mode params) — cannot marshal the canonical-ABI \
                     layout without a memory handle"
                        .into(),
                ));
            };
            let realloc_for_params = if need_outer_write {
                let Some(r) = outer_opts.realloc else {
                    return Err(RuntimeError::Unsupported(
                        "OUTER canon-lift opts declare no `(realloc R)` opt but \
                         the adapter needs to allocate space in OUTER memory \
                         for memory-mode params (each string / list needs a \
                         realloc-provided base pointer) — refusing cleanly \
                         until wit-bindgen or the shim's outer supplies the \
                         realloc opt (typically the outer's core module \
                         exports `cabi_realloc` for interfaces with \
                         memory-mode params, so a missing opt indicates a \
                         bind-time gap rather than a real shape restriction)"
                            .into(),
                    ));
                };
                r
            } else {
                // Zero handle sentinel — never dereferenced when
                // `need_outer_write` is false. Matches the M7 wall #5
                // memory-only sentinel pattern used elsewhere in the
                // crate.
                wasmcm_host_api::FuncHandle::new(0, 0)
            };
            Some(OuterCtx {
                memory: mem,
                realloc: realloc_for_params,
                string_encoding: outer_opts.string_encoding,
                has_realloc: need_outer_write,
            })
        } else {
            None
        };
        // Snapshot everything the trampoline needs at 'static
        // lifetime. The wire signature is the pre-computed LOWER
        // shape (`expected_sig.core_ty`) — the adapter's core func
        // is what the consumer's canon-lower will bind to via
        // `ExternBinding::CoreFunc`.
        let core_ty = expected_sig.core_ty.clone();
        let param_shapes = expected_sig.param_shapes.clone();
        let result_shape = expected_sig.result_shape.clone();
        let params_spilled = expected_sig.params_spilled;
        let results_spilled = expected_sig.results_spilled;
        // Precompute per-param flat-slot counts so the trampoline
        // body can carve wire args without re-walking the shape list.
        let param_flat_lens: Vec<usize> = param_shapes
            .iter()
            .map(|s| match s {
                ValShape::Scalar(_) => 1,
                ValShape::Aggregate { flat, .. } | ValShape::MemoryMode { flat, .. } => {
                    flat.len()
                }
            })
            .collect();
        let sum_param_flat: usize = param_flat_lens.iter().sum();
        let expected_arg_count: usize = sum_param_flat + usize::from(results_spilled);
        let result_flat_len: usize = if results_spilled {
            0
        } else {
            match &result_shape {
                None => 0,
                Some(ValShape::Scalar(_)) => 1,
                Some(ValShape::Aggregate { flat, .. })
                | Some(ValShape::MemoryMode { flat, .. }) => flat.len(),
            }
        };
        // Determine the LIFT-shape wire the shim's raw handle
        // expects. LIFT returns either the flat sequence directly
        // (non-spilled) or a single i32 retptr (spilled). Params on
        // the LIFT side are the same flat sequence as LOWER (both
        // sides flatten from the same CM type); the per-slot INTERP-
        // ETATION differs only for memory-mode leaves (LIFT expects
        // `(ptr, len)` into OUTER memory; LOWER hands over `(ptr,
        // len)` into GUEST memory) — the memory-mode-params path
        // below marshals across those interpretations.
        let shim_expects_retptr_return = results_spilled;
        // Zip param_shapes with their `ValType`s so the memfull
        // walker can drive both directions off the CM type. The
        // outer's canon-lift declared the func with these ValTypes
        // — we snapshot them once at synth time; the trampoline body
        // reaches for them by index.
        let param_vts: Vec<ValType> =
            func_ty.params.iter().map(|(_, vt)| vt.clone()).collect();
        // §16.9.3 (M16 wasi:nn wac-plug crossing fix, output-return
        // direction — scalar-borrow FAST-path translation): for each
        // param whose ValType resolves to `DefValType::Borrow(T)`,
        // record the arg-slot offset. The FAST scalar-only path
        // below passes each param's flat slots through byte-
        // identically to the shim's raw core func, which is the
        // wit-bindgen 0.44+ LIFT-shape signature. For a
        // `borrow<T>` param the shim's `TBorrow::lift(arg0 as usize)`
        // dereferences the wire DIRECTLY as `*mut _TensorRep<T>`;
        // the caller (importer) emitted a HANDLE, so we translate
        // it here to REP via the shared registry lookup before
        // handing off. Without this translation the shim reads a
        // default-initialised struct at a low wasm-memory address
        // (65537 for `<slot=1, gen=1>`).
        //
        // `own<T>` params are NOT recorded here — the M16.9.1
        // handle-on-wire dialect keeps `T::from_handle(HANDLE)` on
        // the receiving guest working, so the pass-through wire is
        // correct for OWN.
        let param_borrow_arg_slots: Vec<usize> = {
            let mut slots: Vec<usize> = Vec::new();
            let mut off = 0usize;
            let local_types_opt: Option<&[Option<TypeDef>]> = if local_types.is_empty() {
                None
            } else {
                Some(local_types)
            };
            for (idx, vt) in param_vts.iter().enumerate() {
                let flat_len = match &param_shapes.get(idx) {
                    Some(ValShape::Scalar(_)) => 1,
                    Some(ValShape::Aggregate { flat, .. })
                    | Some(ValShape::MemoryMode { flat, .. }) => flat.len(),
                    None => 0,
                };
                if flat_len == 1 {
                    if let ValType::Ref(ref_ty) = vt {
                        // Two-tier resolver so interface-local
                        // type-space refs (the wac-plug shape) chase
                        // through the `local_types` override before
                        // falling back to the outer component's
                        // types_by_idx / alias chains.
                        if let Ok(td) = marshal::resolve_local_or_outer_public(
                            component,
                            local_types_opt,
                            *ref_ty,
                        ) {
                            if let TypeDef::Defined(def) = td.as_ref() {
                                if matches!(def, DefValType::Borrow(_)) {
                                    slots.push(off);
                                }
                            }
                        }
                    }
                }
                off += flat_len;
            }
            slots
        };
        let param_borrow_arg_slots_captured = param_borrow_arg_slots;
        // Capture everything the trampoline needs at call time.
        let resources_captured = resources.clone();
        let component_captured: Arc<Component> = Arc::clone(component);
        let param_shapes_captured = param_shapes;
        let result_shape_captured = result_shape;
        let param_flat_lens_captured = param_flat_lens;
        let param_vts_captured = param_vts;
        let local_types_captured: Vec<Option<TypeDef>> = local_types.to_vec();
        let local_to_outer_res_captured: Vec<Option<TypeIdx>> = local_to_outer_res.to_vec();
        let guest_mem_captured = guest_opts;
        let outer_ctx_captured = outer_ctx;
        let shim_handle_captured = shim_handle;
        // Result type ValType (for the `store_value_at_dyn` /
        // `load_value_at_dyn` walk) — needed only when spilled.
        let result_vt_captured: Option<ValType> = match &result_shape_captured {
            Some(ValShape::Aggregate { vt, .. }) | Some(ValShape::MemoryMode { vt, .. }) => {
                Some(vt.clone())
            }
            _ => None,
        };
        let callback: wasmcm_host_api::HostFuncCallbackExt = alloc::sync::Arc::new(
            move |engine_dyn: &dyn wasmcm_host_api::HostEngine,
                  args: &[Value]|
                  -> Result<Vec<Value>, wasmcm_host_api::Error> {
                if args.len() != expected_arg_count {
                    return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm lift-to-lower adapter: expected \
                         {expected_arg_count} flat args, got {n}",
                        n = args.len(),
                    )));
                }
                let (param_args, result_retptr_guest) = if results_spilled {
                    let last = args.len() - 1;
                    let ptr = match args[last] {
                        Value::I32(p) => {
                            #[allow(clippy::cast_sign_loss)]
                            (p as u32)
                        }
                        other => {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm lift-to-lower adapter: result retptr arg \
                                 #{last} must be I32, got {other:?}",
                            )));
                        }
                    };
                    (&args[..last], Some(ptr))
                } else {
                    (args, None)
                };
                let _ = params_spilled;
                let local_ref: Option<&[Option<TypeDef>]> = if local_types_captured.is_empty() {
                    None
                } else {
                    Some(&local_types_captured)
                };
                // Build the LIFT-side flat args. Two paths:
                //   1. FAST: no memory-mode params → LIFT wire is
                //      byte-identical to LOWER wire; pass-through.
                //   2. SLOW: at least one memory-mode param → per-
                //      param `lift_flat_component_value_memfull` from
                //      GUEST memory into a CM value, then
                //      `lower_flat_component_value_memfull` back into
                //      OUTER memory (allocating new space via OUTER's
                //      realloc). Scalars fall through the memfull
                //      walker's scalar/flat_lift arms unchanged, so we
                //      can drive every param through the slow path
                //      once we're already paying for at least one
                //      memory-mode marshal.
                let lift_args: Vec<Value> = if !any_memmode_param {
                    // §16.9.3: scalar-only FAST path — pass-through
                    // is byte-identical except for `borrow<T>` args,
                    // whose wire must be translated from HANDLE
                    // (caller-emitted, wit-bindgen 0.44+ importer
                    // dialect) to REP (shim's `TBorrow::lift(REP)`
                    // dialect). See `param_borrow_arg_slots_captured`.
                    let mut out: Vec<Value> = param_args.to_vec();
                    if !param_borrow_arg_slots_captured.is_empty() {
                        // Wall 27: build the ctx unguarded — the
                        // cross-registry lookup takes the mutex
                        // briefly per translated arg.
                        let l2o_ref: Option<&[Option<TypeIdx>]> =
                            if local_to_outer_res_captured.is_empty() {
                                None
                            } else {
                                Some(&local_to_outer_res_captured)
                            };
                        let resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: l2o_ref,
                        };
                        for &slot in &param_borrow_arg_slots_captured {
                            if let Some(Value::I32(raw)) = out.get(slot).copied() {
                                #[allow(clippy::cast_sign_loss)]
                                let handle = wasmcm_canonical::ResourceHandle::new(raw as u32);
                                if let Some(rep) = resources_ctx
                                    .rep_of_handle_across_registry_pub(handle)
                                {
                                    #[allow(
                                        clippy::cast_possible_truncation,
                                        clippy::cast_possible_wrap
                                    )]
                                    let rep_i32 = rep as u32 as i32;
                                    out[slot] = Value::I32(rep_i32);
                                }
                                // On miss the wire round-trips as
                                // HANDLE — the receiver's raw core
                                // func will trap with a distinctive
                                // resource-slot diagnostic, which is
                                // strictly better than the pre-fix
                                // silent default-struct read.
                            }
                        }
                    }
                    out
                } else {
                    let outer_ctx = outer_ctx_captured.ok_or_else(|| {
                        wasmcm_host_api::Error::Invalid(
                            "wasmcm lift-to-lower adapter: any_memmode_param=true \
                             but OUTER context was not captured — internal \
                             invariant violation (synth-time should have refused)"
                                .into(),
                        )
                    })?;
                    // Wall 27: build the ctx unguarded — leaf ops
                    // lock briefly via `with_registry`.
                    let l2o_ref: Option<&[Option<TypeIdx>]> =
                        if local_to_outer_res_captured.is_empty() {
                            None
                        } else {
                            Some(&local_to_outer_res_captured)
                        };
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    let mut cm_params: Vec<ComponentValue> =
                        Vec::with_capacity(param_shapes_captured.len());
                    let mut off = 0usize;
                    for (idx, (shape, slot_count)) in param_shapes_captured
                        .iter()
                        .zip(param_flat_lens_captured.iter())
                        .enumerate()
                    {
                        let slice = &param_args[off..off + *slot_count];
                        let core_vals = marshal::from_host_values(slice).map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm lift-to-lower adapter: from_host_values \
                                 for param#{idx} ({shape:?}): {e}"
                            ))
                        })?;
                        let vt = &param_vts_captured[idx];
                        let mut cursor = 0usize;
                        let cv = marshal::lift_flat_component_value_memfull(
                            engine_dyn,
                            guest_mem_captured.memory,
                            guest_mem_captured.string_encoding,
                            &component_captured,
                            local_ref,
                            vt,
                            &core_vals,
                            &mut cursor,
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm lift-to-lower adapter: lift param#{idx} \
                                 ({shape:?}) from GUEST memory: {e}"
                            ))
                        })?;
                        cm_params.push(cv);
                        off += *slot_count;
                    }
                    // Lower each CM param into OUTER memory, producing
                    // the LIFT-shape flat wire.
                    let mut out: Vec<CoreValue> = Vec::with_capacity(sum_param_flat);
                    for (idx, cv) in cm_params.iter().enumerate() {
                        let vt = &param_vts_captured[idx];
                        let mut slot = marshal::lower_flat_component_value_memfull(
                            engine_dyn,
                            outer_ctx.memory,
                            outer_ctx.realloc,
                            outer_ctx.string_encoding,
                            &component_captured,
                            local_ref,
                            vt,
                            cv,
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm lift-to-lower adapter: lower param#{idx} \
                                 into OUTER memory: {e}"
                            ))
                        })?;
                        out.append(&mut slot);
                    }
                    marshal::to_host_values(out)
                };
                let lift_out = engine_dyn.call(shim_handle_captured, &lift_args).map_err(
                    |e| {
                        wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm lift-to-lower adapter: shim's raw handle \
                             (`engine.call`) trapped: {e:?}"
                        ))
                    },
                )?;
                // Non-spilled result path: pass the LIFT flat return
                // through as the LOWER flat return unchanged. The
                // outer wall-6 check already agreed on the byte-
                // identical shape for this branch — the trampoline is
                // an identity function for scalar / memfree-aggregate
                // returns.
                if !shim_expects_retptr_return {
                    if lift_out.len() != result_flat_len {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm lift-to-lower adapter (non-spilled): shim \
                             returned {n} flat values, LOWER wire declares \
                             {result_flat_len}",
                            n = lift_out.len(),
                        )));
                    }
                    return Ok(lift_out);
                }
                // Spilled result path: shim returned `[i32]`
                // (retptr_outer into OUTER memory). Read the CM value
                // from OUTER memory, then store it into GUEST memory
                // at the caller-supplied retptr_guest.
                if lift_out.len() != 1 {
                    return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm lift-to-lower adapter (results-spill): shim's \
                         raw handle returned {n} values, expected 1 (retptr)",
                        n = lift_out.len(),
                    )));
                }
                let retptr_outer = match lift_out[0] {
                    Value::I32(p) => {
                        #[allow(clippy::cast_sign_loss)]
                        (p as u32)
                    }
                    other => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm lift-to-lower adapter (results-spill): shim \
                             returned a non-I32 retptr: {other:?}",
                        )));
                    }
                };
                let retptr_guest = result_retptr_guest.ok_or_else(|| {
                    wasmcm_host_api::Error::Invalid(
                        "wasmcm lift-to-lower adapter: results_spilled=true \
                         but no LOWER-side retptr was carved off the wire — \
                         internal invariant violation"
                            .into(),
                    )
                })?;
                let outer_ctx = outer_ctx_captured.ok_or_else(|| {
                    wasmcm_host_api::Error::Invalid(
                        "wasmcm lift-to-lower adapter: results_spilled=true \
                         but OUTER context was not captured — internal \
                         invariant violation (synth-time should have refused)"
                            .into(),
                    )
                })?;
                let result_vt = result_vt_captured.clone().ok_or_else(|| {
                    wasmcm_host_api::Error::Invalid(
                        "wasmcm lift-to-lower adapter: results_spilled=true \
                         but result_shape did not carry a ValType — \
                         internal invariant violation"
                            .into(),
                    )
                })?;
                // Wall 27: build the ctx unguarded — leaf ops lock
                // briefly via `with_registry`.
                let l2o_ref: Option<&[Option<TypeIdx>]> =
                    if local_to_outer_res_captured.is_empty() {
                        None
                    } else {
                        Some(&local_to_outer_res_captured)
                    };
                let mut resources_ctx = marshal::ResourceCtx {
                    resources: &resources_captured,
                    local_to_outer_res: l2o_ref,
                };
                let lifted = marshal::load_value_at_dyn(
                    engine_dyn,
                    &component_captured,
                    local_ref,
                    &result_vt,
                    outer_ctx.memory,
                    retptr_outer,
                    outer_ctx.string_encoding,
                    &mut resources_ctx,
                )
                .map_err(|e| {
                    wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm lift-to-lower adapter: load_value_at_dyn from \
                         OUTER memory at retptr_outer={retptr_outer:#x}: {e}"
                    ))
                })?;
                marshal::store_value_at_dyn(
                    engine_dyn,
                    &component_captured,
                    local_ref,
                    &result_vt,
                    &lifted,
                    guest_mem_captured.memory,
                    retptr_guest,
                    guest_mem_captured.realloc,
                    guest_mem_captured.string_encoding,
                    &mut resources_ctx,
                )
                .map_err(|e| {
                    wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm lift-to-lower adapter: store_value_at_dyn into \
                         GUEST memory at retptr_guest={retptr_guest:#x}: {e}"
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        // Wall-27b: the lift-to-lower adapter's body invokes
        // `engine.call(local_ref, args)` to run the OUTER lift ref
        // (which can suspend when the outer host-call is Suspending-
        // flagged, e.g. wac-composed wasi:random going through a
        // polyfill component). Route via the SUSPENDING ext variant.
        let handle = self
            .engine
            .create_host_func_ext_suspending(core_ty, callback)
            .map_err(RuntimeError::Engine)?;
        Ok(handle)
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn mint_host_callback_handle_memfull(
        &mut self,
        component: &Arc<Component>,
        // R3-Lower B1.3 (ADR-009 Phase 2): the CM-level `FuncType` is
        // threaded through so [`plan::MarshalPlan::try_build`] can
        // compile a per-signature plan at mint time. `param_types` +
        // `result_shape` already carry enough for the memfull walker,
        // but the plan builder needs the whole `FuncType` (param names
        // aren't consulted, but the plan API takes the full struct so
        // the same builder serves the export / with_local / memfull
        // mint sites uniformly).
        func_ty: &wasmcm_ir::FuncType,
        core_ty: wasmcm_host_api::FuncType,
        param_shapes: Vec<ValShape>,
        // M15.7d: raw CM-level `ValType` for each param. Parallel to
        // `param_shapes`. Required by the params-spill path so
        // `load_value_at_dyn` can walk each param off the guest-memory
        // spill tuple at its computed offset — the ValShape enum
        // erases the ValType for the `Scalar` arm, so we can't
        // reconstruct it from `param_shapes` alone.
        param_types: &[ValType],
        result_shape: Option<ValShape>,
        dispatch: HostCallbackDispatch,
        func_idx_in_interface: u32,
        resources: &InstanceResources,
        local_types: &[Option<TypeDef>],
        // Wall 20: see the docstring on
        // [`Self::mint_host_callback_handle_with_local`]'s
        // `local_to_outer_res` param for the fix's motivation. The
        // memfull trampoline is where the wall #20 diagnostic
        // surfaces (its `store result at retptr` frame invokes
        // [`marshal::store_value_at_dyn`] on the memory-mode result,
        // whose `DefValType::Own(TypeIdx(k))` arm routes through
        // [`marshal::resolve_resource_id_local`]).
        local_to_outer_res: &[Option<TypeIdx>],
        mem_ctx: HostCallbackMemory,
        params_spilled: bool,
        results_spilled: bool,
    ) -> Result<FuncHandle, RuntimeError> {
        // M15.7d: precompute the per-param byte offsets inside the
        // params-spill tuple. Canonical-ABI §Flattening: when
        // `len(flat_params) > MAX_FLAT_PARAMS` the caller stores the
        // params as a heterogeneous tuple in linear memory and passes
        // a single `i32` address. The tuple's layout matches the
        // canonical `TupleType(param_types)`: each field is aligned
        // up to its own alignment, then followed by its size.
        //
        // We compute these at synthesis time so the closure can
        // capture a `Vec<u32>` and skip layout math on every call.
        let local_types_opt: Option<&[Option<TypeDef>]> = if local_types.is_empty() {
            None
        } else {
            Some(local_types)
        };
        let param_offsets: Vec<u32> = if params_spilled {
            debug_assert_eq!(
                param_types.len(),
                param_shapes.len(),
                "param_types must be parallel to param_shapes"
            );
            let mut offsets = Vec::with_capacity(param_types.len());
            let mut cursor: u32 = 0;
            for vt in param_types.iter() {
                let field_align =
                    marshal::align_of_vt_local(component, local_types_opt, vt)?;
                let field_size =
                    marshal::size_of_vt_local(component, local_types_opt, vt)?;
                cursor = wasmcm_canonical::align_up(cursor, field_align);
                offsets.push(cursor);
                cursor = cursor.saturating_add(field_size);
            }
            offsets
        } else {
            Vec::new()
        };
        let param_flat_lens: Vec<usize> = param_shapes
            .iter()
            .map(|s| match s {
                ValShape::Scalar(_) => 1,
                ValShape::Aggregate { flat, .. } => flat.len(),
                ValShape::MemoryMode { flat, .. } => flat.len(),
            })
            .collect();
        let sum_param_flat: usize = param_flat_lens.iter().sum();
        // The wire receives either `sum_param_flat` slots for the
        // CM-level params (Flat) OR a single `i32` params-retptr
        // (Spill), plus (when results spill) one trailing `i32`
        // results-retptr. Canonical-ABI §Flattening.
        let expected_arg_count: usize = if params_spilled {
            1
        } else {
            sum_param_flat
        } + usize::from(results_spilled);
        // On the return side, the wire receives the full flat form
        // of the result — unless results spilled, in which case the
        // return list is empty (results have been written into guest
        // memory at the retptr instead).
        let result_flat_len: usize = if results_spilled {
            0
        } else {
            match &result_shape {
                None => 0,
                Some(ValShape::Scalar(_)) => 1,
                Some(ValShape::Aggregate { flat, .. }) => flat.len(),
                Some(ValShape::MemoryMode { flat, .. }) => flat.len(),
            }
        };
        // R3-Lower B1.3 (ADR-009 Phase 2): try to precompile a marshal
        // plan for this memfull trampoline's func signature. Mirrors
        // the with_local mint's B1.2 wiring (see the R3-Lower comment
        // at the top of the closure body for the per-side dispatch
        // strategy).
        //
        // The memfull path is entered when the trampoline's signature
        // has at least one of: a memory-mode leaf (`string` /
        // `list<T>` / `stream` / `future`), a params flat sequence
        // that exceeds `MAX_FLAT_PARAMS`, or a results flat sequence
        // that exceeds `MAX_FLAT_RESULTS`. `MarshalPlan::try_build`
        // refuses memory-mode leaves at the val-op level, so any
        // memfull trampoline whose plan build returned `Some` was
        // entered SOLELY on spill grounds — every leaf is memfree, but
        // the flat width forced the canonical retptr protocol. That is
        // the exact case the per-side plan dispatch below handles: it
        // uses `lift_params_via_plan` when params fit flat (drives the
        // full args slice) and `lower_result_via_plan` when the result
        // fits flat (drives the CM result value onto the flat wire).
        // Whichever side spilled retains the interpreter path
        // (`load_value_at_dyn` for the params-spill retptr,
        // `store_value_at_dyn` for the results-spill retptr) because
        // the plan helpers only speak the flat wire.
        //
        // Honors `self.plan_enabled` so bench harnesses can isolate
        // the plan's contribution via
        // [`Self::set_marshal_plan_enabled`]. Plan-build errors
        // (broken IR) fold to `None` so the interpreter path stays
        // authoritative — mirroring the with_local mint's policy.
        // R4 + G7 combined (2026-08-13): memfull mint gets
        // `try_build_memfull_with_local` — accepts every R3 memfree
        // leaf PLUS list<u8> / string / list<T>-scalar (R4) AND
        // resolves interface-local Refs / bakes local own/borrow
        // ResourceIds (G7 Phase 1 + Phase 2). Plans that end up
        // requiring memory dispatch through `lift_params_via_plan_memfull`
        // / `lower_result_via_plan_memfull` (which take the trampoline's
        // engine + memory + realloc via `plan::MemfullCtx`); memfree
        // plans keep using the existing `lift_params_via_plan` /
        // `lower_result_via_plan` fast path.
        let local_types_for_plan: Option<&[Option<TypeDef>]> = if local_types.is_empty() {
            None
        } else {
            Some(local_types)
        };
        let local_to_outer_res_for_plan: Option<&[Option<TypeIdx>]> =
            if local_to_outer_res.is_empty() {
                None
            } else {
                Some(local_to_outer_res)
            };
        let marshal_plan: Option<Arc<plan::MarshalPlan>> = if self.plan_enabled {
            plan::MarshalPlan::try_build_memfull_with_local(
                component,
                func_ty,
                mem_ctx.string_encoding,
                local_types_for_plan,
                local_to_outer_res_for_plan,
                Some(resources),
            )
            .unwrap_or(None)
            .map(Arc::new)
        } else {
            None
        };
        // R3-Lower B1.3: reuse the SAME runtime-scoped counters that
        // the with_local mint wires (B1.2). Single accounting across
        // both trampoline flavors: `used` bumps when at least one of
        // the two plan helpers actually ran for this invocation;
        // `fallback` bumps otherwise. See the field docstrings on
        // `Runtime::trampoline_plan_used_count` for the contract.
        let plan_used_counter: Arc<AtomicUsize> = Arc::clone(&self.trampoline_plan_used_count);
        let plan_fallback_counter: Arc<AtomicUsize> =
            Arc::clone(&self.trampoline_plan_fallback_count);
        // Capture what the trampoline needs at call time.
        let dispatch_captured = dispatch;
        let resources_captured = resources.clone();
        let component_captured: Arc<Component> = Arc::clone(component);
        let param_shapes_captured = param_shapes;
        let result_shape_captured = result_shape;
        let param_flat_lens_captured = param_flat_lens;
        let marshal_plan_captured = marshal_plan;
        let local_types_captured: Vec<Option<TypeDef>> = local_types.to_vec();
        // M15.7d: capture the raw CM ValTypes + per-param offsets
        // used by the params-spill call path to drive
        // `load_value_at_dyn` at `params_retptr + offsets[i]`.
        // Non-spill calls never index these; keeping them harmless
        // empty vectors avoids branching the capture set on
        // `params_spilled`.
        let param_types_captured: Vec<ValType> = param_types.to_vec();
        let param_offsets_captured: Vec<u32> = param_offsets;
        // Wall 20: capture the local -> outer TypeIdx preimage
        // mapping alongside `local_types_captured`. The `store result
        // at retptr` path (below) hands this to the ResourceCtx so
        // `store_value_at_dyn`'s `DefValType::Own(TypeIdx(k))` arm
        // resolves an interface-local abstract resource slot (whose
        // local body is None) to the outer `ResourceId` recorded by
        // [`build_resource_id_index`] against the enclosing
        // component's `types_by_idx`.
        let local_to_outer_res_captured: Vec<Option<TypeIdx>> = local_to_outer_res.to_vec();
        // Memory-mode context — the engine handle stays as an
        // `Arc<dyn HostEngine>` alongside the memory + realloc
        // handles.  The callback body reaches for it via the widened
        // ext surface's `&dyn HostEngine` argument (which is expected
        // to be the same engine — the caller wired it up); we retain
        // the `Arc` capture so aggregates that need `call_realloc`
        // can pass a `&dyn HostEngine` down without unsafe.
        let mem_ctx_captured = mem_ctx;
        let callback: wasmcm_host_api::HostFuncCallbackExt = alloc::sync::Arc::new(
            move |engine_dyn: &dyn wasmcm_host_api::HostEngine,
                  args: &[Value]|
                  -> Result<Vec<Value>, wasmcm_host_api::Error> {
                if args.len() != expected_arg_count {
                    return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm canon-lower trampoline (memfull): expected \
                         {expected_arg_count} flat args, got {n}",
                        n = args.len(),
                    )));
                }
                let l2o_ref: Option<&[Option<TypeIdx>]> =
                    if local_to_outer_res_captured.is_empty() {
                        None
                    } else {
                        Some(&local_to_outer_res_captured)
                    };
                let memory = mem_ctx_captured.memory;
                let realloc = mem_ctx_captured.realloc;
                let encoding = mem_ctx_captured.string_encoding;
                let local_ref: Option<&[Option<TypeDef>]> = if local_types_captured.is_empty() {
                    None
                } else {
                    Some(&local_types_captured)
                };
                // M15.7d: split off the params-spill retptr (if the
                // params flat sequence exceeded `MAX_FLAT_PARAMS` and
                // collapsed to a single `i32`) and the results-spill
                // retptr (if the results flat sequence exceeded
                // `MAX_FLAT_RESULTS` and the callee expects to write
                // its return through a caller-provided pointer). The
                // wire layout after canonical-ABI flattening is:
                //   - Neither spilled: [flat_params...]
                //   - Only params:     [params_retptr]
                //   - Only results:    [flat_params..., results_retptr]
                //   - Both spilled:    [params_retptr, results_retptr]
                let (params_retptr, param_args, result_retptr): (
                    Option<u32>,
                    &[Value],
                    Option<u32>,
                ) = if params_spilled {
                    let params_ptr = match args[0] {
                        Value::I32(p) => {
                            #[allow(clippy::cast_sign_loss)]
                            (p as u32)
                        }
                        other => {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (memfull): params retptr \
                                 arg #0 must be I32, got {other:?}",
                            )));
                        }
                    };
                    let res_ptr = if results_spilled {
                        match args[1] {
                            Value::I32(p) => {
                                #[allow(clippy::cast_sign_loss)]
                                Some(p as u32)
                            }
                            other => {
                                return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline (memfull): result \
                                     retptr arg #1 must be I32, got {other:?}",
                                )));
                            }
                        }
                    } else {
                        None
                    };
                    (Some(params_ptr), &[] as &[Value], res_ptr)
                } else if results_spilled {
                    let last = args.len() - 1;
                    let ptr = match args[last] {
                        Value::I32(p) => {
                            #[allow(clippy::cast_sign_loss)]
                            (p as u32)
                        }
                        other => {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (memfull): result retptr \
                                 arg #{last} must be I32, got {other:?}",
                            )));
                        }
                    };
                    (None, &args[..last], Some(ptr))
                } else {
                    (None, args, None)
                };
                // R3-Lower B1.3 (ADR-009 Phase 2) per-call plan-usage
                // tracker.  Set to true whenever either of the two
                // per-side plan helpers runs (`lift_params_via_plan`
                // on the params side, `lower_result_via_plan` on the
                // results side).  A single call bumps `used` when
                // this ends true and `fallback` otherwise — see the
                // matching field docstrings on
                // `Runtime::trampoline_plan_used_count`.
                let mut plan_hit_any = false;
                let cm_args: Vec<ComponentValue> = if let Some(retptr) = params_retptr {
                    // M15.7d params-spill path: the CM-level params
                    // live packed as a heterogeneous tuple in guest
                    // memory at `retptr`; walk each per its raw
                    // ValType and precomputed byte offset.
                    //
                    // R3-Lower B1.3: plan helpers only speak the
                    // flat wire, so the params-spill retptr protocol
                    // stays on the interpreter path (plan is skipped
                    // for the params side even when
                    // `marshal_plan_captured` is `Some`).  The
                    // results side may still take the plan fast path
                    // below if it did not spill.
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    let mut out: Vec<ComponentValue> =
                        Vec::with_capacity(param_types_captured.len());
                    for (i, vt) in param_types_captured.iter().enumerate() {
                        let field_off = retptr
                            .checked_add(param_offsets_captured[i])
                            .ok_or_else(|| {
                                wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline (memfull): params \
                                     retptr={retptr:#x} + field offset={} overflows u32",
                                    param_offsets_captured[i],
                                ))
                            })?;
                        let v = marshal::load_value_at_dyn(
                            engine_dyn,
                            &component_captured,
                            local_ref,
                            vt,
                            memory,
                            field_off,
                            encoding,
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (memfull, params-spill): \
                                 load_value_at_dyn param #{i} at \
                                 offset={field_off:#x}: {e}"
                            ))
                        })?;
                        out.push(v);
                    }
                    out
                } else if let Some(plan) = &marshal_plan_captured {
                    // R3-Lower B1.3 fast path (params side). R4
                    // (2026-08-13) extends this to memfull-leaf plans
                    // by routing through
                    // `lift_params_via_plan_memfull` when the plan
                    // requires memory access (`list<u8>` / `string` /
                    // `list<T>` scalar leaves); memfree plans stay on
                    // the existing `lift_params_via_plan` fast path.
                    //
                    // Wall 27 (ADR-015) discipline: neither variant
                    // acquires the resource-registry lock outside a
                    // single leaf op, and the R4 memfull leaves fire
                    // `engine.memory_read` / `engine.call` for
                    // `cabi_realloc` — neither takes a wasmcm-owned
                    // guard, so nothing survives across the JS host
                    // dispatch that fires below.
                    plan_hit_any = true;
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    let lift_res = if plan.requires_memory() {
                        let mcx = plan::MemfullCtx {
                            engine: engine_dyn,
                            memory,
                            realloc,
                            encoding,
                        };
                        plan::lift_params_via_plan_memfull(
                            plan,
                            param_args,
                            &mut resources_ctx,
                            mcx,
                        )
                    } else {
                        plan::lift_params_via_plan(plan, param_args, &mut resources_ctx)
                    };
                    lift_res.map_err(|e| {
                        wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline (memfull): \
                             lift_params_via_plan: {e:?}"
                        ))
                    })?
                } else {
                    // Wall 27: build the ctx unguarded — leaf ops
                    // lock briefly via `with_registry`.
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    let mut out: Vec<ComponentValue> =
                        Vec::with_capacity(param_shapes_captured.len());
                    let mut off = 0usize;
                    for (shape, slot_count) in
                        param_shapes_captured.iter().zip(param_flat_lens_captured.iter())
                    {
                        match shape {
                            ValShape::Scalar(k) => {
                                out.push(
                                    scalar_value_to_component(param_args[off], *k)
                                        .map_err(wasmcm_host_api::Error::Invalid)?,
                                );
                            }
                            ValShape::Aggregate { vt, .. } => {
                                let slice = &param_args[off..off + *slot_count];
                                let core_vals = marshal::from_host_values(slice).map_err(
                                    |e| {
                                        wasmcm_host_api::Error::Invalid(alloc::format!(
                                            "wasmcm canon-lower trampoline: \
                                             from_host_values: {e}"
                                        ))
                                    },
                                )?;
                                let mut cursor = 0usize;
                                let v = marshal::lift_flat_component_value_memfree(
                                    &component_captured,
                                    local_ref,
                                    vt,
                                    &core_vals,
                                    &mut cursor,
                                    &mut resources_ctx,
                                )
                                .map_err(|e| {
                                    wasmcm_host_api::Error::Invalid(alloc::format!(
                                        "wasmcm canon-lower trampoline: lift aggregate \
                                         (memfree): {e}"
                                    ))
                                })?;
                                out.push(v);
                            }
                            ValShape::MemoryMode { vt, .. } => {
                                let slice = &param_args[off..off + *slot_count];
                                let core_vals = marshal::from_host_values(slice).map_err(
                                    |e| {
                                        wasmcm_host_api::Error::Invalid(alloc::format!(
                                            "wasmcm canon-lower trampoline: \
                                             from_host_values (memfull): {e}"
                                        ))
                                    },
                                )?;
                                let mut cursor = 0usize;
                                let v = marshal::lift_flat_component_value_memfull(
                                    engine_dyn,
                                    memory,
                                    encoding,
                                    &component_captured,
                                    local_ref,
                                    vt,
                                    &core_vals,
                                    &mut cursor,
                                    &mut resources_ctx,
                                )
                                .map_err(|e| {
                                    wasmcm_host_api::Error::Invalid(alloc::format!(
                                        "wasmcm canon-lower trampoline: lift aggregate \
                                         (memfull): {e}"
                                    ))
                                })?;
                                out.push(v);
                            }
                        }
                        off += *slot_count;
                    }
                    out
                };
                let cm_out = (dispatch_captured)(func_idx_in_interface, &cm_args).map_err(
                    |e| wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!(
                            "wasmcm HostCallback dispatch (memfull, func_idx={func_idx_in_interface}) \
                             trapped: {e}",
                        ),
                    )),
                )?;
                // Results-spill path (retptr protocol): write the CM
                // result into guest memory at the retptr we carved
                // off `args` above, then return an empty flat vector
                // — the core sig declares `results = []`.
                if let Some(retptr) = result_retptr {
                    let (vt, produced) = match (&result_shape_captured, cm_out.len()) {
                        (Some(shape), 1) => {
                            let vt = match shape {
                                ValShape::Scalar(_) => {
                                    // Scalars never spill (flat len = 1
                                    // ≤ MAX_FLAT_RESULTS), so
                                    // `results_spilled = true` cannot
                                    // co-occur here.
                                    return Err(wasmcm_host_api::Error::Invalid(
                                        "wasmcm canon-lower trampoline (memfull): \
                                         results_spilled=true but result_shape is Scalar — \
                                         internal invariant violation".into(),
                                    ));
                                }
                                ValShape::Aggregate { vt, .. }
                                | ValShape::MemoryMode { vt, .. } => vt.clone(),
                            };
                            (vt, &cm_out[0])
                        }
                        (None, _) => {
                            return Err(wasmcm_host_api::Error::Invalid(
                                "wasmcm canon-lower trampoline (memfull): \
                                 results_spilled=true but result_shape is None — \
                                 internal invariant violation".into(),
                            ));
                        }
                        (Some(_), n) => {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (memfull): interface declared \
                                 one result but dispatcher returned {n} values",
                            )));
                        }
                    };
                    // Wall 27: build the ctx unguarded — leaf ops
                    // lock briefly via `with_registry`.
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    marshal::store_value_at_dyn(
                        engine_dyn,
                        &component_captured,
                        local_ref,
                        &vt,
                        produced,
                        memory,
                        retptr,
                        realloc,
                        encoding,
                        &mut resources_ctx,
                    )
                    .map_err(|e| {
                        wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline (memfull): store result at \
                             retptr={retptr:#x}: {e}"
                        ))
                    })?;
                    // R3-Lower B1.3: results side used
                    // `store_value_at_dyn` (interpreter). Bump the
                    // single per-call counter based on whether
                    // params-side already took the plan fast path.
                    if plan_hit_any {
                        plan_used_counter.fetch_add(1, Ordering::Relaxed);
                    } else {
                        plan_fallback_counter.fetch_add(1, Ordering::Relaxed);
                    }
                    return Ok(Vec::new());
                }
                let out = match (&result_shape_captured, cm_out.len()) {
                    (None, 0) => Vec::new(),
                    (Some(ValShape::Scalar(k)), 1) => {
                        // R3-Lower B1.3: a bare scalar result skips
                        // both the interpreter walker AND the plan
                        // helper — scalars have a trivial single-slot
                        // conversion. Keep plan_hit_any unchanged.
                        let v = component_value_to_scalar(&cm_out[0], *k)
                            .map_err(wasmcm_host_api::Error::Invalid)?;
                        alloc::vec![v]
                    }
                    (Some(ValShape::Aggregate { vt, .. }), 1) => {
                        if let Some(plan) = &marshal_plan_captured {
                            // R3-Lower B1.3 / R4 (2026-08-13) fast
                            // path (results side). Memfree plans
                            // drive the CM result value onto the flat
                            // wire through `lower_result_via_plan`;
                            // R4 memfull plans (list<u8>/string/
                            // list<T> scalar leaves) go through
                            // `lower_result_via_plan_memfull` which
                            // additionally invokes `cabi_realloc` +
                            // `memory_write` for the memfull leaves.
                            //
                            // Wall 27 discipline: identical to the
                            // params-side fast path — no wasmcm-owned
                            // guard survives across a leaf op.
                            plan_hit_any = true;
                            let mut resources_ctx = marshal::ResourceCtx {
                                resources: &resources_captured,
                                local_to_outer_res: l2o_ref,
                            };
                            let lower_res = if plan.requires_memory() {
                                let mcx = plan::MemfullCtx {
                                    engine: engine_dyn,
                                    memory,
                                    realloc,
                                    encoding,
                                };
                                plan::lower_result_via_plan_memfull(
                                    plan,
                                    &cm_out[0],
                                    &mut resources_ctx,
                                    mcx,
                                )
                            } else {
                                plan::lower_result_via_plan(
                                    plan,
                                    &cm_out[0],
                                    &mut resources_ctx,
                                )
                            };
                            let cvs = lower_res.map_err(|e| {
                                wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline (memfull): \
                                     lower_result_via_plan: {e:?}"
                                ))
                            })?;
                            if cvs.len() != result_flat_len {
                                return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline (memfull, plan): \
                                     lowered result produced {n} flat slots but the \
                                     interface declares {result_flat_len}",
                                    n = cvs.len(),
                                )));
                            }
                            cvs
                        } else {
                            // Wall 27: build the ctx unguarded — leaf
                            // ops lock briefly via `with_registry`.
                            let mut resources_ctx = marshal::ResourceCtx {
                                resources: &resources_captured,
                                local_to_outer_res: l2o_ref,
                            };
                            let cvs = marshal::lower_flat_component_value_memfree(
                                &component_captured,
                                local_ref,
                                vt,
                                &cm_out[0],
                                &mut resources_ctx,
                            )
                            .map_err(|e| {
                                wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline: lower aggregate \
                                     (memfree): {e}"
                                ))
                            })?;
                            if cvs.len() != result_flat_len {
                                return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline: lowered aggregate produced \
                                     {n} flat slots but the interface declares {result_flat_len}",
                                    n = cvs.len(),
                                )));
                            }
                            marshal::to_host_values(cvs)
                        }
                    }
                    (Some(ValShape::MemoryMode { vt, .. }), 1) => {
                        // Wall 27: build the ctx unguarded — leaf ops
                        // lock briefly via `with_registry`.
                        let mut resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: l2o_ref,
                        };
                        // R4 (2026-08-13): if the plan built for this
                        // signature accepted a memfull result leaf,
                        // drive the CM result value onto the flat
                        // wire via `lower_result_via_plan_memfull`
                        // (list<u8>/string/list<T>-scalar allocate +
                        // memory_write in one plan-op) instead of
                        // walking the interpreter's recursive
                        // `lower_flat_component_value_memfull` walker.
                        if let Some(plan) = marshal_plan_captured
                            .as_ref()
                            .filter(|p| p.requires_memory())
                        {
                            plan_hit_any = true;
                            let mcx = plan::MemfullCtx {
                                engine: engine_dyn,
                                memory,
                                realloc,
                                encoding,
                            };
                            let cvs = plan::lower_result_via_plan_memfull(
                                plan,
                                &cm_out[0],
                                &mut resources_ctx,
                                mcx,
                            )
                            .map_err(|e| {
                                wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline: \
                                     lower_result_via_plan_memfull: {e:?}"
                                ))
                            })?;
                            if cvs.len() != result_flat_len {
                                return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline (memfull, plan): \
                                     lowered result produced {n} flat slots but the \
                                     interface declares {result_flat_len}",
                                    n = cvs.len(),
                                )));
                            }
                            // Produce the plan's flat wire as this
                            // arm's value; the outer match's
                            // `plan_hit_any` bookkeeping (below)
                            // handles the counter bump.
                            cvs
                        } else {
                            let cvs = marshal::lower_flat_component_value_memfull(
                                engine_dyn,
                                memory,
                                realloc,
                                encoding,
                                &component_captured,
                                local_ref,
                                vt,
                                &cm_out[0],
                                &mut resources_ctx,
                            )
                            .map_err(|e| {
                                wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline: lower aggregate \
                                     (memfull): {e}"
                                ))
                            })?;
                            if cvs.len() != result_flat_len {
                                return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline: lowered memfull produced \
                                     {n} flat slots but the interface declares {result_flat_len}",
                                    n = cvs.len(),
                                )));
                            }
                            marshal::to_host_values(cvs)
                        }
                    }
                    (None, n) => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline (memfull): interface declared no \
                             result but dispatcher returned {n} values",
                        )));
                    }
                    (Some(_), n) => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline (memfull): interface declared one \
                             result but dispatcher returned {n} values",
                        )));
                    }
                };
                // R3-Lower B1.3 single per-call counter bump: `used`
                // if either side of the wire took a plan helper,
                // `fallback` otherwise. Together with the with_local
                // mint's bumps this pair accounts for every canon-
                // lower trampoline invocation the runtime services.
                if plan_hit_any {
                    plan_used_counter.fetch_add(1, Ordering::Relaxed);
                } else {
                    plan_fallback_counter.fetch_add(1, Ordering::Relaxed);
                }
                Ok(out)
            },
        );
        // Wall-27b two-tier dispatch: this memfull trampoline reaches
        // downstream host-calls (via `engine.call` on the local ref or
        // through the CM canon-lower resolution chain) for signatures
        // whose flat wire declares a list<T> / string param or result
        // — e.g. wasi:random/random@0.2.3-get-random-bytes's
        // `(u64) -> list<u8>` classified as memfull. Mint via the
        // SUSPENDING ext variant so the host installs a suspender-
        // carrying dispatch entry on JSPI-capable hosts. Non-JSPI
        // hosts default this to the sync ext mint.
        let handle = self
            .engine
            .create_host_func_ext_suspending(core_ty, callback)
            .map_err(RuntimeError::Engine)?;
        Ok(handle)
    }

    /// M12e-beta.3 async-callback counterpart of
    /// [`Self::mint_host_callback_handle_with_local`] — used when
    /// `Canon::Lower { opts, .. }` declares `opts.callback = Some(F)`.
    ///
    /// The synthesised trampoline body:
    /// 1. Lifts flat args into [`ComponentValue`]s (scalar +
    ///    memfree-aggregate shapes — memory-mode + async is deferred
    ///    per the routing check in the caller).
    /// 2. Fires the underlying host dispatch (whatever the CM async
    ///    import is logically doing).
    /// 3. Fires the resolved `opts.callback` [`FuncHandle`] via
    ///    `engine.call` with the CM-spec-defined
    ///    `[event: i32, waitable: i32, payload: i32]` arg tuple.
    ///    Beta.3 uses `(SUBTASK, 0, 0)` — no real subtask table is
    ///    threaded yet; the tuple keeps the trampoline spec-shape-
    ///    compatible so a subtask-table landing can drop in without a
    ///    callback-signature break.
    /// 4. Lowers the dispatch's return value onto the flat wire — per
    ///    the spec's "async import returns a subtask handle or void"
    ///    contract, we currently reflect whatever the classic memfree
    ///    path would produce (the same code shape); a real subtask-
    ///    handle return is deferred alongside the beta.4 subtask-table
    ///    landing.
    ///
    /// The trampoline runs synchronously today: it invokes the
    /// callback FuncHandle right after the host dispatch returns,
    /// inside the guest's original `engine.call` on the imported
    /// function. This gives the "auto-fires the callback without host
    /// cooperation" contract the milestone commits to, even before a
    /// full fiber scheduler wire lands (see
    /// `docs/m12e-scheduler-design.md` §Beta.3 for the wire the
    /// scheduler-fiber variant will follow — same widening, same
    /// trait method, additional capture of the attached scheduler).
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn mint_host_callback_handle_async(
        &mut self,
        core_ty: wasmcm_host_api::FuncType,
        param_shapes: Vec<ValShape>,
        result_shape: Option<ValShape>,
        dispatch: HostCallbackDispatch,
        func_idx_in_interface: u32,
        resources: &InstanceResources,
        component: &Arc<Component>,
        local_types: &[Option<TypeDef>],
        // Wall 20: parallels
        // [`Self::mint_host_callback_handle_with_local`]'s
        // `local_to_outer_res` param — see that docstring for the
        // fix's motivation. Threaded into the async trampoline's
        // ResourceCtx so `own` / `borrow` arms of the walker resolve
        // interface-local resource Refs through the outer preimage.
        local_to_outer_res: &[Option<TypeIdx>],
        callback_handle: FuncHandle,
    ) -> Result<FuncHandle, RuntimeError> {
        // ADR-015 INV-3 (Gap E): the trampoline body below fires
        // `engine_dyn.call(callback_handle, ...)` from inside the outer
        // trampoline (see the `engine_dyn.call` call at
        // `lib.rs` further down in this function).  That sync re-entry
        // is CM-legal only when the backing engine exposes a
        // per-invocation caller-mediated surface — the
        // `EngineCapabilities.caller_mediated_call` bit added for
        // ADR-015 D-3. Backends that report `false` (mock, WAMR
        // pre-Blocker-2, `HostEngineWasm` pre-caller-mediated-wire)
        // MUST refuse the async binding at synthesis time rather than
        // survive to call time and trap opaquely.
        if !self.engine.engine_capabilities().caller_mediated_call {
            return Err(RuntimeError::CallerMediatedCallRequired {
                operation: "mint_host_callback_handle_async",
            });
        }
        let param_flat_lens: Vec<usize> = param_shapes
            .iter()
            .map(|s| match s {
                ValShape::Scalar(_) => 1,
                ValShape::Aggregate { flat, .. } => flat.len(),
                ValShape::MemoryMode { flat, .. } => flat.len(),
            })
            .collect();
        let expected_arg_count: usize = param_flat_lens.iter().sum();
        let result_flat_len: usize = match &result_shape {
            None => 0,
            Some(ValShape::Scalar(_)) => 1,
            Some(ValShape::Aggregate { flat, .. }) => flat.len(),
            Some(ValShape::MemoryMode { flat, .. }) => flat.len(),
        };
        // Capture what the trampoline needs at call time.
        let dispatch_captured = dispatch;
        let resources_captured = resources.clone();
        let component_captured: Arc<Component> = Arc::clone(component);
        let param_shapes_captured = param_shapes;
        let result_shape_captured = result_shape;
        let param_flat_lens_captured = param_flat_lens;
        let local_types_captured: Vec<Option<TypeDef>> = local_types.to_vec();
        // Wall 20: parallel to the memfull path — capture the
        // local -> outer TypeIdx preimage so the async trampoline's
        // ResourceCtx can resolve interface-local resource Refs.
        let local_to_outer_res_captured: Vec<Option<TypeIdx>> = local_to_outer_res.to_vec();
        // CM async-callback three-i32 spec:
        //   [event: i32, waitable: i32, payload: i32] -> [i32]
        // Beta.3 uses the SUBTASK event ordinal with placeholder
        // waitable + payload words. `SUBTASK = 1` per the CM spec's
        // `event-code` enum; beta.4 will thread real subtask ids +
        // return-payload pointers once the subtask table lands.
        const EVENT_SUBTASK: i32 = 1;
        let callback: wasmcm_host_api::HostFuncCallbackAsync = alloc::sync::Arc::new(
            move |engine_dyn: &dyn wasmcm_host_api::HostEngine,
                  args: &[Value]|
                  -> Result<Vec<Value>, wasmcm_host_api::Error> {
                if args.len() != expected_arg_count {
                    return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm canon-lower trampoline (async): expected \
                         {expected_arg_count} flat args, got {n}",
                        n = args.len(),
                    )));
                }
                let local_ref: Option<&[Option<TypeDef>]> = if local_types_captured.is_empty() {
                    None
                } else {
                    Some(&local_types_captured)
                };
                let l2o_ref: Option<&[Option<TypeIdx>]> =
                    if local_to_outer_res_captured.is_empty() {
                        None
                    } else {
                        Some(&local_to_outer_res_captured)
                    };
                // Lift each param off the flat wire — mirror of the
                // memfree scalar/aggregate path in
                // [`Self::mint_host_callback_handle_with_local`].
                let cm_args: Vec<ComponentValue> = {
                    // Wall 27: build the ctx unguarded — leaf ops
                    // lock briefly via `with_registry`.
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    let mut out: Vec<ComponentValue> =
                        Vec::with_capacity(param_shapes_captured.len());
                    let mut off = 0usize;
                    for (shape_index, (shape, slot_count)) in param_shapes_captured
                        .iter()
                        .zip(param_flat_lens_captured.iter())
                        .enumerate()
                    {
                        match shape {
                            ValShape::Scalar(k) => {
                                out.push(
                                    scalar_value_to_component(args[off], *k)
                                        .map_err(wasmcm_host_api::Error::Invalid)?,
                                );
                            }
                            ValShape::Aggregate { vt, .. } => {
                                let slice = &args[off..off + *slot_count];
                                let core_vals = marshal::from_host_values(slice).map_err(
                                    |e| {
                                        wasmcm_host_api::Error::Invalid(alloc::format!(
                                            "wasmcm canon-lower trampoline (async): \
                                             from_host_values: {e}"
                                        ))
                                    },
                                )?;
                                let mut cursor = 0usize;
                                let v = marshal::lift_flat_component_value_memfree(
                                    &component_captured,
                                    local_ref,
                                    vt,
                                    &core_vals,
                                    &mut cursor,
                                    &mut resources_ctx,
                                )
                                .map_err(|e| {
                                    wasmcm_host_api::Error::Invalid(alloc::format!(
                                        "wasmcm canon-lower trampoline (async): lift aggregate: {e}"
                                    ))
                                })?;
                                out.push(v);
                            }
                            ValShape::MemoryMode { .. } => {
                                // Wall 27 diagnostic (docs/wall-27-
                                // investigation.md). Was
                                // `unreachable!()`; the wasm target
                                // strips panic messages so the JS
                                // side saw only "unreachable". A
                                // typed Trap::Other carries the shape
                                // info through the transport intact.
                                return Err(wasmcm_host_api::Error::Trap(
                                    wasmcm_host_api::TrapCode::Other(alloc::format!(
                                        "wall27 routing miss (async dispatch, func_idx={}): \
                                         MemoryMode param at shape_index={}, shape={:?}; \
                                         all_param_shapes={:?}; result_shape={:?}",
                                        func_idx_in_interface,
                                        shape_index,
                                        shape,
                                        param_shapes_captured,
                                        result_shape_captured,
                                    )),
                                ));
                            }
                        }
                        off += *slot_count;
                    }
                    out
                };
                // Fire the underlying host dispatch — this is the
                // classic canon-lower call the sync path also performs.
                let cm_out = (dispatch_captured)(func_idx_in_interface, &cm_args).map_err(
                    |e| wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!(
                            "wasmcm HostCallback dispatch (async, func_idx={func_idx_in_interface}) \
                             trapped: {e}",
                        ),
                    )),
                )?;
                // Lower the dispatch's return value back onto the flat
                // wire — mirror of the memfree path.
                let out = match (&result_shape_captured, cm_out.len()) {
                    (None, 0) => Vec::new(),
                    (Some(ValShape::Scalar(k)), 1) => {
                        let v = component_value_to_scalar(&cm_out[0], *k)
                            .map_err(wasmcm_host_api::Error::Invalid)?;
                        alloc::vec![v]
                    }
                    (Some(ValShape::Aggregate { vt, .. }), 1) => {
                        // Wall 27: build the ctx unguarded — leaf ops
                        // lock briefly via `with_registry`.
                        let mut resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: l2o_ref,
                        };
                        let cvs = marshal::lower_flat_component_value_memfree(
                            &component_captured,
                            local_ref,
                            vt,
                            &cm_out[0],
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (async): lower aggregate: {e}"
                            ))
                        })?;
                        if cvs.len() != result_flat_len {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (async): lowered aggregate \
                                 produced {n} flat slots but the interface declares \
                                 {result_flat_len}",
                                n = cvs.len(),
                            )));
                        }
                        marshal::to_host_values(cvs)
                    }
                    (None, n) => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline (async): interface declared no \
                             result but dispatcher returned {n} values",
                        )));
                    }
                    (Some(_), n) => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline (async): interface declared one \
                             result but dispatcher returned {n} values",
                        )));
                    }
                };
                // M12e-beta.3 fully-automatic callback firing:
                // invoke the resolved `opts.callback` FuncHandle via
                // the engine. Any error surfaces as a trap so the
                // guest observes the failure. The callback's own
                // return value is ignored per the CM spec (the guest
                // consumes it via context/task-state, not via the
                // async-import's return value).
                let cb_args = alloc::vec![
                    Value::I32(EVENT_SUBTASK),
                    Value::I32(0), // waitable — no subtask table yet
                    Value::I32(0), // payload — spec's context-word
                ];
                let _cb_out = engine_dyn.call(callback_handle, &cb_args).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!(
                            "wasmcm canon-lower trampoline (async): opts.callback \
                             invocation failed: {e}"
                        ),
                    ))
                })?;
                Ok(out)
            },
        );
        let handle = self
            .engine
            .create_host_func_async(core_ty, callback)
            .map_err(RuntimeError::Engine)?;
        Ok(handle)
    }

    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon resource.new T`.
    ///
    /// Guest-visible signature is `[rep: rep_core_ty] -> [handle: i32]`;
    /// the callback locks the shared registry, mints a fresh owning
    /// handle stamped with this instance's [`InstanceOwner`], and
    /// returns the packed handle as an `i32`.
    ///
    /// wit-bindgen 0.36+ carryover — before this arm existed, hitting
    /// a `canon resource.new` in a core-func slot surfaced as an
    /// `Unsupported` synthesis error even at instantiate time, blocking
    /// the P3 adapter-component parse-and-instantiate probe.
    ///
    /// # Wire convention
    ///
    /// wit-bindgen 0.36-emitted guest code stores the returned wire
    /// verbatim and dereferences it directly as a `*mut T` (the `rep`
    /// value it just passed in — typically a `Box::into_raw` pointer)
    /// — the generated bodies never call `[resource-rep]` and never
    /// import it. Confirmed empirically by tracing the wasi-p2-fs
    /// shim's `descriptor.get-type` / `.get-flags` bodies (they
    /// `i32.load` at `wire + 0` for the `Kind` discriminant, `+12`
    /// for the flags byte — layout of the Rust `DescriptorImpl`).
    ///
    /// So this trampoline must return the *rep itself* as the wire
    /// under `[resource-new]` — otherwise the shim treats a
    /// packed-slot-generation handle as if it were a pointer and
    /// reads garbage from low memory (address 0..0x100000 is all
    /// zeros pre-data-segment, so a small handle like `1` silently
    /// resolves to `Kind::Preopen { index: 0 }` on every method
    /// call, which explains why `open-at` returns a wire that later
    /// resolves to the preopen — the M6 no-registry counter fixture
    /// happens to pass because its own reps are the same small ints
    /// as the packed handles).
    ///
    /// The registry entry is still minted so `resource_live_count`
    /// and the M6/M7 defined-resource paths continue to book-keep.
    /// The handle numeric value is intentionally discarded here —
    /// the wire is the rep, and `adopt_wire_handle` / `wire_of_by_id`
    /// on the LIFT/LOWER side of the wac boundary already pass raw
    /// values through for imported-resource conduits.
    ///
    /// §16.9.1 (M16 wasi:nn wac-plug crossing fix): the a55c9e4
    /// rep-on-wire convention above is the wit-bindgen 0.36
    /// dialect. wit-bindgen 0.44+ generates a symmetric
    /// `T::_resource_new(rep)` / `T::_resource_rep(handle)` pair
    /// where the guest STORES the trampoline's return value as an
    /// opaque handle-index and re-hands it to
    /// `[resource-rep]` on later methods to reach the rep. If the
    /// component imports `[resource-rep]T` (detected via
    /// [`InstanceResources::is_handle_on_wire_dialect`], populated at
    /// instance build from `component.canon`), return the
    /// handle-index instead so the guest's stored value round-trips
    /// through `resource.rep` correctly. Without this switch, a
    /// wac-plug crossing where the smoke consumer passes a tensor
    /// back to the satisfier's `compute` traps at
    /// `[resource-rep]tensor(handle=rep)` — rep unpacks as
    /// `(slot=rep&0xFFFF, gen=rep>>16)` and the satisfier's tensor
    /// table (2 entries) has no such slot.
    fn synthesize_resource_new_trampoline(
        &mut self,
        component: &Component,
        target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let rep_ty = resource_rep_core_ty(component, target)?;
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![rep_ty],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        // Session-14: resolve `target` to a `ResourceId` at synth
        // time via THIS instance's own map. Capturing the id (not the
        // TypeIdx) means the closure never consults `type_idx_to_id`
        // at all — and a nested shim's trampoline lands in the
        // outer's shared table without ever going through a
        // registry-scoped TypeIdx map.
        let id = resources.resource_id(target)?;
        // §16.9.1: capture the dialect flag at synth time; the
        // component's canon list is immutable-after-parse, so this
        // decision is stable for the lifetime of the trampoline.
        let handle_on_wire = resources.is_handle_on_wire_dialect(id);
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let rep_u64 = read_rep_arg(args, rep_ty).map_err(wasmcm_host_api::Error::Invalid)?;
                // §15.9 trace op 18: resource.new entry (task=target,
                // slot=0, value=rep_u64 as guest sees it).
                trace_record(18, target.0, 0, rep_u64);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let handle = reg.new_own(id, rep_u64).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(alloc::format!(
                        "canon resource.new trampoline: {e}"
                    )))
                })?;
                // §15.9 trace op 19: resource.new result (task=target,
                // slot=minted_handle, value=rep_u64 stored).
                trace_record(19, target.0, handle.as_u32(), rep_u64);
                if handle_on_wire {
                    // §16.9.1: dialect 2 (wit-bindgen 0.44+). Return the
                    // handle-index; the guest stores it and re-hands
                    // it to `[resource-rep]` on later methods.
                    #[allow(clippy::cast_possible_wrap)]
                    Ok(alloc::vec![Value::I32(handle.as_u32() as i32)])
                } else {
                    // §15.9 a55c9e4: dialect 1 (wit-bindgen 0.36). The
                    // guest treats the wire as the rep pointer and
                    // never calls `[resource-rep]`.
                    #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
                    Ok(alloc::vec![Value::I32(rep_u64 as u32 as i32)])
                }
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon resource.drop T`.
    ///
    /// Guest-visible signature is `[handle: i32] -> []`. The callback
    /// locks the shared registry and consumes the entry via
    /// [`CanonResourceRegistry::drop_own`] — which performs the
    /// ownership + stale-generation + outstanding-borrow checks. If
    /// the resource type declared a `(dtor F)` at parse time, the drop
    /// synthesised here still succeeds *without* firing the dtor: dtor
    /// invocation from inside a `HostFuncCallback` closure would
    /// require re-entering [`HostEngine::call`] mid-callback, which is
    /// not universally supported across engine adapters. The dtor
    /// still fires on the host-driven [`RuntimeInstance::drop_resource`]
    /// path. This gap is documented on the field docstring of
    /// [`RuntimeInstance::resource_dtors`] and by
    /// `CanonResourceRegistry::drop_own`.
    fn synthesize_resource_drop_trampoline(
        &mut self,
        _component: &Component,
        target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        // Session-14: resolve `target` at synth time via THIS
        // instance's own map. Capturing the id shields the closure
        // from cross-instance TypeIdx collisions in a parent-shared
        // registry composition. See the synth-time resolution note
        // on `synthesize_resource_new_trampoline`.
        let id = resources.resource_id(target)?;
        // §16.9.1: capture THIS instance's owner (not the shared
        // registry's) so the drop's ownership check names the
        // satisfier when a satisfier's guest drops a self-minted
        // resource under wac-plug composition. See
        // [`InstanceResources::owner`].
        let caller = resources.owner;
        let registry = resources.registry.clone();
        // nm3 (F2 landing): Arc-clone of the per-instance observer
        // map. The trampoline consults it AFTER the drop finishes
        // (see the fire block below the match) so late registrations
        // — a JS driver wiring observers up after
        // `instantiateWithImports` returned — are visible to every
        // subsequent drop, even though the trampoline itself was
        // synthesised at instantiate time.
        let observers = resources.imported_drop_observers.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let handle = read_handle_arg(args).map_err(wasmcm_host_api::Error::Invalid)?;
                // §15.9 trace op 22: resource.drop entry.
                trace_record(22, target.0, handle.as_u32(), 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                // nm3: track whether this drop was "effective" — a
                // successful reclaim or the Wall-15 SlotOutOfBounds
                // spec-defined no-op. Both cases mean the guest is
                // done with this handle from the caller-visible
                // perspective, so the imported-resource-drop observer
                // fires for both. StaleHandle / OutstandingBorrows /
                // WrongOwner do NOT fire the observer — those arms
                // reject the drop and the handle stays live.
                let effective_drop;
                match reg.drop_own_by(id, handle, caller) {
                    Ok(_) => {
                        effective_drop = true;
                    }
                    // Wall 15: `SlotOutOfBounds` on canon.resource.drop
                    // is the wac-composed shim stack's borrow-cleanup
                    // arm — a wit-bindgen-emitted `Drop` on a Rust
                    // `Descriptor` / `TerminalOutput` etc. runs
                    // `[resource-drop]X(handle)` at scope-close time.
                    // Under the M6 shortcut the wire between the
                    // caller-side canon-lower and the shim's
                    // canon-lift carries the underlying `rep`, not the
                    // table's handle-index — the shim's Rust struct
                    // stores that rep as `.handle` and hands it to the
                    // drop trampoline. The shared resource table has
                    // no entry at that slot ordinal (it was never
                    // minted through `canon.resource.new`), so a
                    // strict drop traps with `SlotOutOfBounds` and
                    // aborts the pipeline mid-cleanup — even though
                    // the spec's `canon.resource.drop` on a borrowed
                    // handle is defined as a no-op that just removes
                    // the borrow marker.
                    //
                    // Treat `SlotOutOfBounds` as that spec-defined
                    // no-op. `StaleHandle` (generation mismatch) still
                    // traps — that arm names a genuine double-drop /
                    // forged-handle bug the diagnostic must surface.
                    // `OutstandingBorrows` and `WrongOwner` likewise
                    // still trap — those arms are the M7 cross-instance
                    // enforcement that this shortcut does not weaken.
                    Err(RuntimeError::Resource(
                        wasmcm_resources::ResourceError::SlotOutOfBounds { .. },
                    )) => {
                        // Wall-15 spec-defined no-op — still an
                        // effective drop from the guest's perspective.
                        effective_drop = true;
                    }
                    Err(e) => {
                        let live = reg.live_count(id);
                        let raw = handle.as_u32();
                        return Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon resource.drop trampoline: {e} \
                                 (target=type_idx#{ti}, resource_id={id:?}, \
                                 handle_raw={raw}, live_before={live})",
                                ti = target.0,
                            )),
                        ));
                    }
                }
                // Release the registry lock BEFORE firing the
                // observer. A well-behaved observer that reaches back
                // into the runtime (e.g. queries `live_count` for
                // telemetry, or drops a *different* resource on a
                // notification of THIS one) would otherwise deadlock
                // against the very lock we still hold.
                drop(reg);
                if effective_drop {
                    // Short critical section: clone the Arc, release
                    // the observers lock, then invoke outside. The
                    // observer itself may re-enter the observers map
                    // (registering / unregistering for a different
                    // ResourceId) without deadlocking on this same
                    // lock.
                    let observer = observers.try_lock().and_then(|map| map.get(&id).cloned());
                    if let Some(cb) = observer {
                        cb(handle);
                    }
                }
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon resource.rep T`.
    ///
    /// Guest-visible signature is `[handle: i32] -> [rep: rep_core_ty]`.
    /// Locks the shared registry, reads the entry's `rep_value`, and
    /// returns it in the appropriate core-Wasm value shape.
    fn synthesize_resource_rep_trampoline(
        &mut self,
        component: &Component,
        target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let rep_ty = resource_rep_core_ty(component, target)?;
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: alloc::vec![rep_ty],
        };
        // Session-14: same rationale as
        // `synthesize_resource_new_trampoline` — resolve at synth
        // time so the closure only touches the shared tables via a
        // known-good id.
        let id = resources.resource_id(target)?;
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let handle = read_handle_arg(args).map_err(wasmcm_host_api::Error::Invalid)?;
                // §15.9 trace op 20: resource.rep entry.
                trace_record(20, target.0, handle.as_u32(), 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let rep = reg.rep(id, handle).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(alloc::format!(
                        "canon resource.rep trampoline: {e}"
                    )))
                })?;
                // §15.9 trace op 21: resource.rep result — the rep the
                // guest gets back for its handle.
                trace_record(21, target.0, handle.as_u32(), rep);
                Ok(alloc::vec![rep_value_to_core(rep, rep_ty)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon error-context.new $opts` (M12a).
    ///
    /// Guest-visible signature is `[msg_ptr: i32, msg_len: i32] ->
    /// [handle: i32]`.  The debug-string payload lives in the guest's
    /// linear memory; because the [`HostFuncCallback`] surface does
    /// not expose the engine or memory handle to the closure (see the
    /// notes on [`Self::mint_host_callback_handle`] — the callback is
    /// deliberately narrow to keep the fast path allocation-free), the
    /// trampoline registers the `(msg_ptr, msg_len)` pair on the
    /// error-context table as an *unresolved* slot.  The caller-facing
    /// surface ([`RuntimeInstance::error_context_debug_message`]) can
    /// still round-trip host-inserted strings, and a component that
    /// declares this canon but never invokes it now instantiates.
    ///
    /// Invocation-time payload lift (reading UTF-8 from guest memory
    /// into the slot's `String` payload) is the follow-up sub-milestone
    /// M12a.2 — it requires either widening `HostFuncCallback` to
    /// carry a caller/memory handle or introducing an
    /// invocation-context threadlocal.  Until it lands, the slot's
    /// payload is `None` and [`ErrorContextTable::debug_message`]
    /// returns an empty string — the same shape a spec-conformant
    /// guest that never populated the payload would see.
    fn synthesize_error_context_new_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![
                wasmcm_host_api::ValType::I32,
                wasmcm_host_api::ValType::I32,
            ],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (_msg_ptr, _msg_len) = read_ptr_len_args(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                // Register an empty payload — the M12a.2 follow-up
                // wires the guest-memory read.  Storing `None` is
                // observationally identical to "payload not yet lifted"
                // and lets `debug-message` return the empty string
                // rather than trap.
                let handle = reg.error_contexts.insert(None);
                #[allow(clippy::cast_possible_wrap)]
                Ok(alloc::vec![Value::I32(handle as i32)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon error-context.debug-message $opts` (M12a).
    ///
    /// Guest-visible signature is `[handle: i32, out_ptr: i32] -> []`.
    /// The callback resolves the handle against the shared
    /// error-context table and — pending the M12a.2 guest-memory write
    /// wiring — asserts the slot exists.  When the slot payload is
    /// present, the outer marshal loop (still to land in M12a.2) will
    /// lower it through `cabi_realloc` into the `out_ptr` list-
    /// descriptor.  Today the callback returns cleanly for a valid
    /// handle and traps on an unknown one, matching the shape a guest
    /// would see once the payload wire lands.
    fn synthesize_error_context_debug_message_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![
                wasmcm_host_api::ValType::I32,
                wasmcm_host_api::ValType::I32,
            ],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (handle, _out_ptr) = read_ptr_len_args(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let _msg = reg.error_contexts.debug_message(handle).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon error-context.debug-message trampoline: {e}"),
                    ))
                })?;
                // Payload lower into guest memory at `out_ptr` is the
                // M12a.2 follow-up.  Today: no-op after the handle
                // resolves, so a component that only mints and drops
                // error-context handles (without reading the debug
                // string) round-trips cleanly.
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon error-context.drop` (M12a).
    ///
    /// Guest-visible signature is `[handle: i32] -> []`.  Fully
    /// executable today — no memory access, so the closure only needs
    /// the shared error-context table.
    fn synthesize_error_context_drop_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let handle = read_handle_u32_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.error_contexts.drop_handle(handle).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon error-context.drop trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    // ---------------------------------------------------------------
    // M12b — Futures tier A trampolines
    //
    // Every future canon that reaches a guest module as a core-func
    // import has a fixed core-Wasm signature dictated by the CM
    // canonabi. Tier A implements the state-machine transitions —
    // handle allocation, single-shot write, pending-traps read, drop
    // reference-counting — but does NOT plumb the payload copy
    // through guest memory. `future.read` / `future.write` from the
    // guest side of the wire trap when the caller passes a non-null
    // memory address: the resolve-then-read invariant path a same-
    // task synchronous guest uses is host-driven through
    // [`RuntimeInstance::future_resolve`] +
    // [`RuntimeInstance::future_take_ready`], both of which the tier
    // A trampolines already satisfy through the shared
    // [`FutureTable`]. See
    // `docs/holdout-1-async-cm-scoping.md` §M12b.
    // ---------------------------------------------------------------

    /// `canon future.new $t` — `[] -> [i64]`.
    ///
    /// Allocates a pending slot and returns the two packed handles
    /// (writable in the high 32 bits, readable in the low 32 bits).
    /// This matches the same u64 wire result wasmtime uses at
    /// [`wasmtime_environ::component`] for the corresponding
    /// intrinsic.
    fn synthesize_future_new_trampoline(
        &mut self,
        target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: alloc::vec![wasmcm_host_api::ValType::I64],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let (read_h, write_h) = reg.futures.allocate(target);
                let packed: u64 =
                    (u64::from(write_h) << 32) | u64::from(read_h);
                #[allow(clippy::cast_possible_wrap)]
                Ok(alloc::vec![Value::I64(packed as i64)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon future.read $t $opts` — `[i32, i32] -> [i32]`.
    ///
    /// Tier A: only exercised by the host-driven resolve-then-read
    /// invariant. A guest-side call always traps — either because
    /// the slot is still Pending (the invariant is violated) or
    /// because the payload-into-memory copy would need engine +
    /// memory access we don't thread into `HostFuncCallback`. Cases:
    ///
    /// - Stale handle → trap.
    /// - Wrong end (writer handle used) → trap.
    /// - Pending payload → trap with `ReadPending` diagnostic.
    /// - Ready payload → trap with a documented "Tier-A: use
    ///   `RuntimeInstance::future_take_ready`" pointer (the value is
    ///   consumed on this call so a subsequent host-side take fails;
    ///   this is fine because the host would never mix the two).
    fn synthesize_future_read_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32, wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (raw_handle, _addr) = read_future_read_write_args(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                match reg.futures.read(raw_handle) {
                    Ok(_value) => Err(wasmcm_host_api::Error::Trap(
                        wasmcm_host_api::TrapCode::Other(
                            "canon future.read trampoline (M12b tier A): the slot was \
                             Ready but the guest-side memory copy is not wired — the \
                             payload has been consumed. Use \
                             `RuntimeInstance::future_take_ready` from the host to \
                             observe values in tier A."
                                .into(),
                        ),
                    )),
                    Err(e) => Err(wasmcm_host_api::Error::Trap(
                        wasmcm_host_api::TrapCode::Other(alloc::format!(
                            "canon future.read trampoline: {e}"
                        )),
                    )),
                }
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon future.write $t $opts` — `[i32, i32] -> [i32]`.
    ///
    /// Tier A: guest-side write cannot lift the payload out of guest
    /// memory (no memory access from `HostFuncCallback`); it traps.
    /// The [`FutureTable::write`] path exercised by
    /// [`RuntimeInstance::future_resolve`] is the tier-A resolve
    /// mechanism. Once M12c wires memory into the trampoline this
    /// arm can start copying.
    fn synthesize_future_write_trampoline(
        &mut self,
        _target: TypeIdx,
        _resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32, wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                Err(wasmcm_host_api::Error::Trap(
                    wasmcm_host_api::TrapCode::Other(
                        "canon future.write trampoline (M12b tier A): guest-side write \
                         requires lifting the payload out of guest memory, which is not \
                         wired at tier A. Use `RuntimeInstance::future_resolve` from \
                         the host to install a Ready payload."
                            .into(),
                    ),
                ))
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon future.cancel-read $t` — `[i32] -> [i32]`.
    ///
    /// Tier A: no scheduler, no blocked read to unblock. Returns
    /// DONE synchronously for any live handle; stale handles trap.
    fn synthesize_future_cancel_read_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_future_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.futures.cancel(raw).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon future.cancel-read trampoline: {e}"),
                    ))
                })?;
                Ok(alloc::vec![Value::I32(future_status::DONE)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon future.cancel-write $t` — `[i32] -> [i32]`. Mirror of
    /// [`Self::synthesize_future_cancel_read_trampoline`].
    fn synthesize_future_cancel_write_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_future_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.futures.cancel(raw).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon future.cancel-write trampoline: {e}"),
                    ))
                })?;
                Ok(alloc::vec![Value::I32(future_status::DONE)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon future.drop-readable $t` — `[i32] -> []`.
    ///
    /// Releases the readable end. When both ends have dropped, the
    /// slot itself is retired (see [`FutureTable::drop_end`]).
    fn synthesize_future_drop_readable_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_future_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.futures.drop_end(raw, true).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon future.drop-readable trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon future.drop-writable $t` — `[i32] -> []`. Mirror of
    /// [`Self::synthesize_future_drop_readable_trampoline`].
    fn synthesize_future_drop_writable_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_future_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.futures.drop_end(raw, false).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon future.drop-writable trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }
    // ---------------------------------------------------------------
    // M12e-alpha — Waitable-set trampolines.
    //
    // Five canon arms, each backed by an `Arc<spin::Mutex<
    // CanonResourceRegistry>>` clone captured by the closure. Same
    // lock discipline as the M12b future trampolines: acquire, touch
    // the table, release — never re-enter `engine.call`.
    //
    // Signatures (per `CanonicalABI.md` §Waitables and wasmparser
    // 0.254 opcode payloads):
    //
    // | Op                    | Params                    | Result |
    // |-----------------------|---------------------------|--------|
    // | waitable-set.new      | []                        | [i32]  |
    // | waitable.join         | [waitable:i32, set:i32]   | []     |
    // | waitable-set.poll     | [set:i32, mem_addr:i32]   | [i32]  |
    // | waitable-set.wait     | [set:i32, mem_addr:i32]   | [i32]  |
    // | waitable-set.drop     | [set:i32]                 | []     |
    //
    // The `mem_addr` param on poll/wait is where the beta scheduler
    // will write the 8-byte event payload (ordinal + value) — alpha
    // ignores it because `poll` never reports a Ready event and
    // `wait` traps before writing.
    // ---------------------------------------------------------------

    /// `canon waitable-set.new` — `[] -> [i32]`. Allocate a fresh
    /// waitable set; return its handle.
    fn synthesize_waitable_set_new_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Diagnostic entry — op=10 (waitable-set.new).
                trace_record(10, 0, 0, 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let handle = reg.waitable_sets.allocate();
                // Post-alloc: value_lo carries the returned handle.
                trace_record(11, 0, 0, u64::from(handle));
                #[allow(clippy::cast_possible_wrap)]
                Ok(alloc::vec![Value::I32(handle as i32)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon waitable.join` — `[waitable:i32, set:i32] -> []`.
    /// State-only push in alpha. Beta will grow this to also plumb
    /// the wake-side subscription so a Ready event on the waitable
    /// wakes the set.
    fn synthesize_waitable_join_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32, wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (waitable, set) = read_waitable_join_args(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Diagnostic entry — op=12 (waitable.join).
                // task_id=set, slot=waitable so we can inspect both args.
                trace_record(12, set, waitable, 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.waitable_sets.join(set, waitable).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon waitable.join trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon waitable-set.poll $mem` — `[set:i32, addr:i32] -> [i32]`.
    ///
    /// M12e-beta.1: if the current thread is inside a fiber managed by
    /// the [`crate::scheduler::AsyncScheduler`], drain the scheduler's
    /// per-set event queue instead of the alpha-shape unconditional
    /// NONE. That drains events enqueued by
    /// [`crate::AsyncScheduler::signal_set_ready`] (used by host code
    /// to model a future / stream / subtask completion). Outside a
    /// fiber the trampoline keeps the alpha behaviour: the set's own
    /// [`WaitableSetTable::poll`] returns None because no wake-side
    /// is wired into the table itself.
    fn synthesize_waitable_set_poll_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32, wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (set, _addr) = read_waitable_set_mem_args(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Diagnostic entry — op=13 (waitable-set.poll).
                trace_record(13, set, 0, 0);
                // Validate the set handle first via the state table.
                {
                    // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                    reg.waitable_sets.poll(set).map_err(|e| {
                        wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                            alloc::format!("canon waitable-set.poll trampoline: {e}"),
                        ))
                    })?;
                }
                // Scheduler-aware drain when inside a fiber.
                #[cfg(feature = "scheduler-fiber")]
                if crate::scheduler::sched::in_fiber() {
                    match crate::scheduler::sched::poll_set(set) {
                        Ok(Some((ordinal, _payload))) => {
                            #[allow(clippy::cast_possible_wrap)]
                            return Ok(alloc::vec![Value::I32(ordinal as i32)]);
                        }
                        Ok(None) => return Ok(alloc::vec![Value::I32(waitable_event::NONE)]),
                        Err(e) => {
                            return Err(wasmcm_host_api::Error::Trap(
                                wasmcm_host_api::TrapCode::Other(alloc::format!(
                                    "canon waitable-set.poll trampoline (scheduler): {e}"
                                )),
                            ))
                        }
                    }
                }
                Ok(alloc::vec![Value::I32(waitable_event::NONE)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon waitable-set.wait $mem` — `[set:i32, addr:i32] -> [i32]`.
    ///
    /// M12e-beta.1: when the trampoline runs inside a
    /// [`crate::scheduler::AsyncScheduler`]-managed fiber, the wait
    /// suspends the fiber into the scheduler's park queue for `set`
    /// and resumes with the ordinal of the event that fired. Outside
    /// a fiber the trampoline keeps the M12e-alpha trap with the
    /// scheduler-pointer diagnostic — the alpha refuse-to-degrade
    /// contract still holds for guests that reach `wait` without a
    /// scheduler on the stack.
    fn synthesize_waitable_set_wait_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32, wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (set, _addr) = read_waitable_set_mem_args(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Diagnostic entry — op=14 (waitable-set.wait).
                trace_record(14, set, 0, 0);
                // Validate the set handle exists before consulting
                // the scheduler — a stale-handle wait surfaces the
                // same crisp diagnostic as it did in alpha.
                {
                    // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                    if !reg.waitable_sets.is_live(set) {
                        return Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon waitable-set.wait trampoline: \
                                 waitable-set handle 0x{set:x} refers to a released slot"
                            )),
                        ));
                    }
                }
                // Beta.1: scheduler-aware suspend when inside a fiber.
                #[cfg(feature = "scheduler-fiber")]
                if crate::scheduler::sched::in_fiber() {
                    return match crate::scheduler::sched::wait_on_set(set) {
                        Ok((ordinal, _payload)) => {
                            #[allow(clippy::cast_possible_wrap)]
                            Ok(alloc::vec![Value::I32(ordinal as i32)])
                        }
                        Err(e) => Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon waitable-set.wait trampoline (scheduler): {e}"
                            )),
                        )),
                    };
                }
                // No scheduler on the stack — trap with the alpha
                // diagnostic that points at the beta feature flag.
                Err(wasmcm_host_api::Error::Trap(
                    wasmcm_host_api::TrapCode::Other(alloc::format!(
                        "canon waitable-set.wait trampoline: {}",
                        WaitableSetError::WaitRequiresScheduler,
                    )),
                ))
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon waitable-set.drop` — `[i32] -> []`. Release the set;
    /// alpha refuses non-empty sets.
    fn synthesize_waitable_set_drop_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let handle = read_waitable_set_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Diagnostic entry — op=15 (waitable-set.drop).
                trace_record(15, handle, 0, 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.waitable_sets.drop_set(handle).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon waitable-set.drop trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    // ---------------------------------------------------------------
    // M12e-alpha — adjacent async-task diagnostic-only trampolines.
    //
    // `task.cancel`, `subtask.cancel`, `subtask.drop` are meaningless
    // without a scheduler; alpha promotes them out of `Canon::Deferred`
    // so the trampoline layer can surface a specific "you reached the
    // M12e async family; beta is not landed" diagnostic that names the
    // exact op, rather than the generic "deferred canon" message from
    // `synthesize_canon_lower_func`'s Deferred arm.
    // ---------------------------------------------------------------

    /// `canon task.cancel` — `[] -> []`.
    ///
    /// **M12e-beta.2:** in-fiber → mark the calling fiber cancelled
    /// via [`crate::scheduler::sched::cancel_current`]; the fiber's
    /// next suspend point returns [`crate::SchedulerError::Cancelled`],
    /// which the fiber body propagates by returning. Out-of-fiber
    /// keeps the alpha trap (task.cancel outside a scheduler is
    /// meaningless — there is no task to cancel).
    fn synthesize_task_cancel_trampoline(&mut self) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: Vec::new(),
        };
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                #[cfg(feature = "scheduler-fiber")]
                if crate::scheduler::sched::in_fiber() {
                    return match crate::scheduler::sched::cancel_current() {
                        Ok(()) => Ok(Vec::new()),
                        Err(e) => Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon task.cancel trampoline (scheduler): {e}"
                            )),
                        )),
                    };
                }
                Err(wasmcm_host_api::Error::Trap(
                    wasmcm_host_api::TrapCode::Other(
                        "canon task.cancel trampoline: task cancellation requires \
                         a cooperative scheduler; the calling code is not running \
                         inside an `AsyncScheduler`-managed fiber. Spawn the guest \
                         call via `AsyncScheduler::spawn` for cancellation to be \
                         meaningful."
                            .into(),
                    ),
                ))
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon subtask.cancel` — `[i32] -> [i32]`.
    ///
    /// **M12e-beta.2:** in-fiber → interpret the u32 arg as a
    /// [`crate::TaskId`] and mark that subtask cancelled via
    /// [`crate::scheduler::sched::cancel_task`]; returns 0 (DONE)
    /// on success. Beta.2 does not maintain a separate subtask
    /// handle table — every u32 the guest sees corresponds 1:1 to a
    /// scheduler [`crate::TaskId`] the host spawned via
    /// [`crate::AsyncScheduler::spawn`]. That's tighter than the CM
    /// spec's abstract subtask-handle namespace but sufficient for
    /// beta.2's "make the trampoline executable" scope; a full
    /// subtask handle table lands in a beta.3 (or absorbs into
    /// wasip3 work). Out-of-fiber keeps the trap.
    fn synthesize_subtask_cancel_trampoline(&mut self) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = match args.first() {
                    #[allow(clippy::cast_sign_loss)]
                    Some(Value::I32(v)) => *v as u32,
                    _ => {
                        return Err(wasmcm_host_api::Error::Invalid(
                            "canon subtask.cancel trampoline: expected [i32] arg".into(),
                        ));
                    }
                };
                #[cfg(feature = "scheduler-fiber")]
                if crate::scheduler::sched::in_fiber() {
                    return match crate::scheduler::sched::cancel_task(
                        crate::scheduler::TaskId(raw),
                    ) {
                        Ok(()) => Ok(alloc::vec![Value::I32(0)]),
                        Err(e) => Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon subtask.cancel trampoline (scheduler): {e}"
                            )),
                        )),
                    };
                }
                Err(wasmcm_host_api::Error::Trap(
                    wasmcm_host_api::TrapCode::Other(
                        "canon subtask.cancel trampoline: subtask cancellation \
                         requires a cooperative scheduler; the calling code is not \
                         running inside an `AsyncScheduler`-managed fiber."
                            .into(),
                    ),
                ))
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon subtask.drop` — `[i32] -> []`. Alpha: trap.
    fn synthesize_subtask_drop_trampoline(&mut self) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                Err(wasmcm_host_api::Error::Trap(
                    wasmcm_host_api::TrapCode::Other(
                        "canon subtask.drop trampoline (M12e-alpha): subtask handles \
                         are minted by the scheduler M12e-beta lands. Alpha refuses \
                         (no subtask table exists to look up the handle against)."
                            .into(),
                    ),
                ))
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }
    // ---------------------------------------------------------------
    // M12d — Streams tier A trampolines
    //
    // Tier A treats streams as host-driven bounded ring buffers: the
    // producer (host-side [`RuntimeInstance::stream_write_host`] or a
    // guest-side canon.stream.write whose payload is trivial) pushes
    // items; the consumer drains via
    // [`RuntimeInstance::stream_read_host`] or a guest-side
    // canon.stream.read. `stream.read` / `stream.write` return a
    // `{count, status}` bit-packed i32 per the canonical-ABI spec
    // (`CanonicalABI.md` §Streams). See [`stream_status`] for the
    // packing and [`docs/holdout-1-async-cm-scoping.md`] §M12d for
    // tier boundaries.
    //
    // Payload-copy limitations mirror futures tier A: the
    // [`HostFuncCallback`] surface does not thread engine + memory
    // handles into the closure, so a guest-side `stream.read` /
    // `stream.write` cannot lift/lower the payload out of / into guest
    // memory. When a guest invokes these directly the trampoline
    // returns a status word describing the observation without copying
    // any payload (CLOSED for read on drained-closed slots, BLOCKED
    // for write on full buffer) — enough for a guest to make an ABI-
    // correct progress decision. The host-driven ring-buffer API is
    // the tier-A payload path.
    // ---------------------------------------------------------------

    /// `canon stream.new $t` — `[] -> [i64]`.
    ///
    /// Allocates a stream slot with an empty ring buffer (default
    /// capacity, see [`StreamTable::DEFAULT_CAPACITY`]) and returns the
    /// two packed handles (writable in the high 32 bits, readable in
    /// the low 32 bits). Matches the wasmtime intrinsic's return
    /// shape.
    fn synthesize_stream_new_trampoline(
        &mut self,
        target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: alloc::vec![wasmcm_host_api::ValType::I64],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Diagnostic entry — op=16 (stream.new).
                trace_record(16, 0, 0, 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let (read_h, write_h) = reg.streams.allocate(target);
                // Post-alloc: value_lo=read_h, task_id=write_h.
                trace_record(17, u32::from(write_h), 0, u64::from(read_h));
                let packed: u64 = (u64::from(write_h) << 32) | u64::from(read_h);
                #[allow(clippy::cast_possible_wrap)]
                Ok(alloc::vec![Value::I64(packed as i64)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon stream.read $t $opts` — `[i32, i32, i32] -> [i32]`.
    ///
    /// Guest passes `[handle: i32, buf_ptr: i32, buf_len: i32]`; the
    /// trampoline returns a `{count, status}` bit-packed i32 (see
    /// [`pack_stream_result`] for the layout). Tier A: the trampoline
    /// cannot lift the payload out of the ring buffer into guest
    /// memory (no engine access from the callback), so it only
    /// resolves the status word:
    ///
    /// - Stale handle → trap (wire error, not an ABI-valid state).
    /// - Wrong end (writer handle used) → trap.
    /// - Reader-alive slot with drained buffer AND writer dropped →
    ///   `{count=0, status=CLOSED}`.
    /// - Reader-alive slot with drained buffer AND writer alive →
    ///   `{count=0, status=BLOCKED}` (no scheduler to unblock).
    /// - Reader-alive slot with items available → trap: the ring has
    ///   items to drain but the tier-A trampoline cannot copy them
    ///   into guest memory. Use
    ///   [`RuntimeInstance::stream_read_host`] from the host to drain
    ///   in tier A.
    fn synthesize_stream_read_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![
                wasmcm_host_api::ValType::I32,
                wasmcm_host_api::ValType::I32,
                wasmcm_host_api::ValType::I32,
            ],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (raw_handle, _buf_ptr, _buf_len) =
                    read_stream_read_write_args(args)
                        .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                match reg.streams.observe_read(raw_handle) {
                    Ok(StreamReadObs::EmptyClosed) => {
                        Ok(alloc::vec![Value::I32(pack_stream_result(
                            0,
                            stream_status::CLOSED,
                        ))])
                    }
                    Ok(StreamReadObs::EmptyOpen) => {
                        Ok(alloc::vec![Value::I32(pack_stream_result(
                            0,
                            stream_status::BLOCKED,
                        ))])
                    }
                    Ok(StreamReadObs::ItemsAvailable(_n)) => Err(
                        wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                            "canon stream.read trampoline (M12d tier A): the ring \
                             buffer has items to drain but the guest-side memory copy \
                             is not wired — use \
                             `RuntimeInstance::stream_read_host` from the host to \
                             observe values in tier A."
                                .into(),
                        )),
                    ),
                    Err(e) => Err(wasmcm_host_api::Error::Trap(
                        wasmcm_host_api::TrapCode::Other(alloc::format!(
                            "canon stream.read trampoline: {e}"
                        )),
                    )),
                }
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon stream.write $t $opts` — `[i32, i32, i32] -> [i32]`.
    ///
    /// Guest passes `[handle: i32, src_ptr: i32, src_len: i32]`; the
    /// trampoline returns a `{count, status}` bit-packed i32. Tier A
    /// cannot lift the payload out of guest memory into the ring
    /// buffer (no engine access from the callback), so:
    ///
    /// - Stale handle → trap.
    /// - Wrong end (reader handle used) → trap.
    /// - Writer-alive slot with a full ring buffer → `{count=0,
    ///   status=BLOCKED}`.
    /// - Writer-alive slot with capacity → trap: the ring can accept
    ///   items but the tier-A trampoline cannot lift them out of
    ///   guest memory. Use [`RuntimeInstance::stream_write_host`] from
    ///   the host to push items in tier A.
    fn synthesize_stream_write_trampoline(
        &mut self,
        target: TypeIdx,
        opts: &wasmcm_ir::CanonOpts,
        component: &Arc<Component>,
        core_instances: &[RuntimeCoreInstance],
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        // Task-#18 (M12d tier A guest-side write): resolve the caller's
        // linear memory once at synth time so the callback can lift
        // bytes via `engine.memory_read`. Falls back to the pre-#18
        // capacity-refusal when `opts.memory` is None — that shape (no
        // memory declared) is only meaningful for streams with a
        // scalar-flat element type wit-bindgen never emits, so the
        // refusal continues to be the correct diagnostic there.
        let guest_memory: Option<MemoryHandle> = match opts.memory {
            Some(mem_idx) => Some(self.resolve_core_mem(component, mem_idx, core_instances)?),
            None => None,
        };

        // Path B (M12d tier B for stream.write): resolve `target` from
        // the stream type-idx to the element type T (the `Some(_)`
        // payload of `DefValType::Stream`). For `T = u8` we keep the
        // fast bulk memory_read + per-byte U8 path. For all other T we
        // walk element-by-element through the memory-mode lifter so
        // the stream buffer stores fully-lifted `ComponentValue`s
        // (records, variants, lists, etc.) — which the JS-side
        // consumer receives verbatim through `wasmcm_stream_read`.
        let element_ty: Option<ValType> = {
            let td = crate::resolve_type_def(component, target).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "stream.write trampoline: could not resolve stream TypeIdx({}) to a type def",
                    target.0,
                ))
            })?;
            match td {
                TypeDef::Defined(dvt) => match &*dvt {
                    DefValType::Stream(inner) => {
                        inner.as_ref().map(|boxed| (**boxed).clone())
                    }
                    other => {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "stream.write trampoline: TypeIdx({}) resolved to non-stream defval {other:?}",
                            target.0,
                        )));
                    }
                },
                other => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "stream.write trampoline: TypeIdx({}) resolved to non-defined type {other:?}",
                        target.0,
                    )));
                }
            }
        };
        let is_u8_element = matches!(
            element_ty.as_ref(),
            Some(ValType::Prim(PrimValType::U8)),
        );
        let encoding = opts.string_encoding;
        // Clone the InstanceResources so the closure can construct a
        // ResourceCtx per-call (needed by load_value_at_dyn). Cheap:
        // two Arc::clones per the InstanceResources doc comment.
        let instance_resources = resources.clone();
        let component_arc = component.clone();

        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![
                wasmcm_host_api::ValType::I32,
                wasmcm_host_api::ValType::I32,
                wasmcm_host_api::ValType::I32,
            ],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        // Route through `create_host_func_ext` so the callback body
        // has `&dyn HostEngine` access for `memory_read`. The pre-#18
        // signature relied on the narrow `HostFuncCallback` (no engine
        // access) — the doc-string on `HostFuncCallbackExt` calls out
        // this exact use case (list<u8>-style memory-mode lifts).
        let callback: wasmcm_host_api::HostFuncCallbackExt = Arc::new(
            move |engine_dyn: &dyn wasmcm_host_api::HostEngine,
                  args: &[Value]|
                  -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (raw_handle, src_ptr, src_len) =
                    read_stream_read_write_args(args)
                        .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                match reg.streams.observe_write(raw_handle) {
                    Ok(StreamWriteObs::BufferFull) => {
                        Ok(alloc::vec![Value::I32(pack_stream_result(
                            0,
                            stream_status::BLOCKED,
                        ))])
                    }
                    Ok(StreamWriteObs::Capacity(cap)) => {
                        // Path B (M12d tier B for stream.write): the
                        // path splits by element type. For `stream<u8>`
                        // (Prim(U8)) the fast bulk-copy path stores
                        // each byte as `ComponentValue::U8` — that's
                        // the pre-tier-B behaviour. For any other
                        // element type T the memfull walker below
                        // lifts N = min(src_len, cap) elements from
                        // guest memory via `load_value_at_dyn`, so the
                        // stream buffer stores fully-lifted values.
                        // JS consumers read the values verbatim; no
                        // memory-mode decoder needed browser-side.
                        let memory = guest_memory.ok_or_else(|| {
                            wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                                "canon stream.write trampoline: \
                                 opts.memory is None but the buffer has capacity — \
                                 the guest passed a memory-backed pointer with no \
                                 memory declared on the canon op. Emit \
                                 `canon stream.write $t (memory $M)` in wit-bindgen \
                                 output, or use \
                                 `RuntimeInstance::stream_write_host` from the host."
                                    .into(),
                            ))
                        })?;
                        let take = core::cmp::min(src_len as usize, cap as usize);
                        let items_result: Result<
                            alloc::vec::Vec<ComponentValue>,
                            wasmcm_host_api::Error,
                        > = if is_u8_element {
                            let bytes = engine_dyn
                                .memory_read(memory, u64::from(src_ptr), take as u64)
                                .map_err(wasmcm_host_api::Error::from)?;
                            Ok(bytes.into_iter().map(ComponentValue::U8).collect())
                        } else {
                            // Drop the registry lock across the memory-
                            // mode lifts — load_value_at_dyn locks the
                            // shared registry internally via
                            // ResourceCtx::with_registry for resource
                            // resolution, and we can't hold two locks
                            // on the same Arc<Mutex>. Single-threaded
                            // wasm32 means no other writer races us
                            // between drop and re-lock.
                            drop(reg);
                            let Some(elem_vt) = element_ty.as_ref() else {
                                return Err(wasmcm_host_api::Error::Trap(
                                    wasmcm_host_api::TrapCode::Other(
                                        "canon stream.write trampoline: \
                                         non-u8 stream with no declared \
                                         element type (`stream<>`), don't \
                                         know how to lift"
                                            .into(),
                                    ),
                                ));
                            };
                            let elem_size = crate::marshal::size_of_vt(
                                &component_arc,
                                elem_vt,
                            )
                            .map_err(|e| {
                                wasmcm_host_api::Error::Trap(
                                    wasmcm_host_api::TrapCode::Other(alloc::format!(
                                        "canon stream.write trampoline: \
                                         size_of element: {e:?}"
                                    )),
                                )
                            })?;
                            let mut out: alloc::vec::Vec<ComponentValue> =
                                alloc::vec::Vec::with_capacity(take);
                            let mut ctx = crate::marshal::ResourceCtx {
                                resources: &instance_resources,
                                local_to_outer_res: None,
                            };
                            for i in 0..take {
                                let off = src_ptr.wrapping_add(
                                    (i as u32).wrapping_mul(elem_size),
                                );
                                let v = crate::marshal::load_value_at_dyn(
                                    engine_dyn,
                                    &component_arc,
                                    None,
                                    elem_vt,
                                    memory,
                                    off,
                                    encoding,
                                    &mut ctx,
                                )
                                .map_err(|e| {
                                    wasmcm_host_api::Error::Trap(
                                        wasmcm_host_api::TrapCode::Other(
                                            alloc::format!(
                                                "canon stream.write trampoline: \
                                                 memfull lift at elem {i}: {e:?}"
                                            ),
                                        ),
                                    )
                                })?;
                                out.push(v);
                            }
                            Ok(out)
                        };
                        let items = items_result?;
                        // Re-acquire the lock (was released for the
                        // memfull walk) and push. `push` on the same
                        // slot ordinal is safe because slot IDs are
                        // grow-only and the pre-check has already
                        // reserved capacity.
                        let mut reg2 = registry.try_lock().ok_or_else(|| {
                            wasmcm_host_api::Error::Trap(
                                wasmcm_host_api::TrapCode::Other(
                                    "wall27: stream.write memfull re-lock: \
                                     resource registry contended"
                                        .into(),
                                ),
                            )
                        })?;
                        let accepted = reg2.streams.push(raw_handle, items).map_err(|e| {
                            wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                                alloc::format!("canon stream.write trampoline: {e}"),
                            ))
                        })?;
                        Ok(alloc::vec![Value::I32(pack_stream_result(
                            accepted as u32,
                            stream_status::COMPLETED,
                        ))])
                    }
                    Err(e) => Err(wasmcm_host_api::Error::Trap(
                        wasmcm_host_api::TrapCode::Other(alloc::format!(
                            "canon stream.write trampoline: {e}"
                        )),
                    )),
                }
            },
        );
        self.engine
            .create_host_func_ext(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon stream.cancel-read $t` — `[i32] -> [i32]`.
    ///
    /// Tier A: no scheduler, no blocked read to unblock. Returns
    /// DONE synchronously for any live handle; stale handles trap.
    fn synthesize_stream_cancel_read_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_stream_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.streams.cancel(raw).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon stream.cancel-read trampoline: {e}"),
                    ))
                })?;
                Ok(alloc::vec![Value::I32(pack_stream_result(
                    0,
                    stream_status::COMPLETED,
                ))])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon stream.cancel-write $t` — `[i32] -> [i32]`. Mirror of
    /// [`Self::synthesize_stream_cancel_read_trampoline`].
    fn synthesize_stream_cancel_write_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_stream_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.streams.cancel(raw).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon stream.cancel-write trampoline: {e}"),
                    ))
                })?;
                Ok(alloc::vec![Value::I32(pack_stream_result(
                    0,
                    stream_status::COMPLETED,
                ))])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon stream.drop-readable $t` — `[i32] -> []`.
    ///
    /// Releases the readable end. When both ends have dropped, the
    /// slot itself is retired (see [`StreamTable::drop_end`]).
    fn synthesize_stream_drop_readable_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_stream_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.streams.drop_end(raw, true).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon stream.drop-readable trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon stream.drop-writable $t` — `[i32] -> []`. Mirror of
    /// [`Self::synthesize_stream_drop_readable_trampoline`]. When the
    /// writer drops with items still buffered, subsequent reads drain
    /// the buffer then observe the CLOSED status.
    fn synthesize_stream_drop_writable_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_stream_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.streams.drop_end(raw, false).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon stream.drop-writable trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }


    // ---------------------------------------------------------------
    // M12c — Async-task minimal trampolines
    //
    // Every arm below is backed by the per-instance
    // [`AsyncTaskTable`] on [`CanonResourceRegistry`] — no scheduler,
    // no fibers, no waitables.  Single-task mode: the runtime treats
    // every canon lift as running one implicit task; `task.return`
    // captures into `AsyncTaskTable::return_value` and the host-facing
    // `RuntimeInstance::take_task_return` observes it.  See
    // `docs/holdout-1-async-cm-scoping.md` §M12c.
    // ---------------------------------------------------------------

    /// `canon task.return $result $opts` — capture the guest's async
    /// task-return value into the per-instance `TaskState`.
    ///
    /// Signature is `[<flat result>] -> []`.  Distinct trampoline
    /// flavour: the callback has no result on the wasm side — the
    /// value goes into instance state and the outer caller pulls it
    /// via `RuntimeInstance::take_task_return`.
    ///
    /// M12c minimal scope: `result` is `None` or a memory-free
    /// aggregate / scalar (parallel to Holdout 3's canon-lower
    /// aggregate boundary).  `string` / `list<T>` in the result surface
    /// as `Unsupported` at synthesis time — the trampoline has no
    /// engine handle to reach guest memory or drive realloc, so the
    /// same architectural boundary applies.
    fn synthesize_task_return_trampoline(
        &mut self,
        component: &Arc<Component>,
        result: Option<wasmcm_ir::ValType>,
        opts: &wasmcm_ir::CanonOpts,
        core_instances: &[RuntimeCoreInstance],
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        // M12c memory-mode follow-up: derive HostCallbackMemory from
        // the task.return's own canonical opts, adapted from the
        // `synthesize_canon_lower_func` pattern at commit 61da105.
        //
        // task.return is a LIFT-only site — the guest already spilled
        // its returned `string` / `list<T>` / aggregate into `(memory
        // M)` before invoking the trampoline; the trampoline reads
        // those bytes and never writes.  Concretely, wit-bindgen emits
        // `canon task.return (memory M) string-encoding=E` (no
        // `realloc R`) for the common cases because there is nothing
        // to allocate on the lift path.  Accept `memory`-only opts;
        // synthesize a null-slot `FuncHandle` for `realloc` — the
        // memfull-lift walker below never touches it (that field is
        // only relevant on lower paths).  Refuse when even `memory`
        // is missing.
        let opts_derived_memory: Option<HostCallbackMemory> =
            match opts.memory {
                Some(mem_idx) => {
                    let memory = self.resolve_core_mem(component, mem_idx, core_instances)?;
                    let realloc = match opts.realloc {
                        Some(realloc_idx) => {
                            self.resolve_core_func(component, realloc_idx, core_instances)?
                        }
                        // Null-sentinel slot 0: task.return's lift path
                        // never dereferences `realloc`. If a future
                        // caller adds a lower-side task.* op that reuses
                        // this trampoline shape, it must reject a
                        // null-sentinel realloc explicitly.
                        None => wasmcm_host_api::FuncHandle::new(0, 0),
                    };
                    Some(HostCallbackMemory {
                        memory,
                        realloc,
                        string_encoding: opts.string_encoding,
                    })
                }
                None => None,
            };
        // Classify the result type into a param-shape / flat-length
        // pair.  `None` collapses to zero params — a same-task guest
        // whose async body returns unit still calls task.return with
        // no wasm-side operands, matching wit-bindgen's emit.
        let (result_shape, result_flat_len) = match &result {
            None => (None, 0usize),
            Some(vt) => {
                let shape = val_shape_of(component, None, vt)?;
                let flat_len = match &shape {
                    ValShape::Scalar(_) => 1usize,
                    ValShape::Aggregate { flat, .. } => flat.len(),
                    ValShape::MemoryMode { flat, .. } => {
                        // M12c memory-mode follow-up: accept the shape
                        // when the task.return's opts named the guest's
                        // `(memory M)` — the callback body below lifts
                        // via `lift_flat_component_value_memfull` through
                        // the `HostCallbackMemory`. `realloc` is not
                        // required (task.return is a lift-only site);
                        // see the derivation above for the null-sentinel
                        // rationale. Refuse when even `memory` is missing.
                        if opts_derived_memory.is_none() {
                            return Err(RuntimeError::Unsupported(alloc::format!(
                                "canon task.return trampoline (M12c): memory-mode result \
                                 type requires (memory M) canonical opt for the lift path, \
                                 but this task.return has memory={m:?}. Callers producing \
                                 string / list<T> / aggregate results must emit the memory \
                                 opt on the task.return canon so the trampoline can lift \
                                 the payload from guest memory. See \
                                 docs/holdout-1-async-cm-scoping.md §M12c.",
                                m = opts.memory,
                            )));
                        }
                        flat.len()
                    }
                };
                (Some(shape), flat_len)
            }
        };
        let mut params: Vec<wasmcm_host_api::ValType> = Vec::with_capacity(result_flat_len);
        match &result_shape {
            None => {}
            Some(ValShape::Scalar(k)) => {
                params.push(core_valtype_of(*k));
            }
            Some(ValShape::Aggregate { flat, .. }) => {
                for f in flat {
                    params.push(*f);
                }
            }
            Some(ValShape::MemoryMode { flat, .. }) => {
                for f in flat {
                    params.push(*f);
                }
            }
        }
        let core_ty = wasmcm_host_api::FuncType {
            params,
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        // Session-14: capture the full [`InstanceResources`] so the
        // `ResourceCtx` this trampoline builds resolves TypeIdx via
        // THIS instance's own map — same isolation the m12c follow-up
        // gives the Resource* trampolines by pre-resolving at synth
        // time.
        let resources_captured = resources.clone();
        let async_task = Arc::clone(&self.async_task);
        let component_captured: Arc<Component> = Arc::clone(component);
        let result_shape_captured = result_shape;
        // The MemoryMode branch reaches for `&dyn HostEngine` to
        // pipe memory reads through the host — Scalar/Aggregate paths
        // ignore the engine binding.  Route through the Ext callback
        // surface uniformly so a single closure covers every shape;
        // the extra `_engine` bind on the memfree arms is a no-op.
        let mem_ctx_captured = opts_derived_memory;
        let callback: wasmcm_host_api::HostFuncCallbackExt = Arc::new(
            move |engine_dyn: &dyn wasmcm_host_api::HostEngine,
                  args: &[Value]|
                  -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Lift the flat wire into an owned ComponentValue.
                // Unit collapses to an empty tuple sentinel so the
                // host-facing take path can distinguish "task returned
                // unit" from "task never called task.return".
                let value: ComponentValue = match &result_shape_captured {
                    None => {
                        if !args.is_empty() {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline: result type is unit \
                                 but callback received {n} arg(s)",
                                n = args.len(),
                            )));
                        }
                        ComponentValue::Tuple(Vec::new())
                    }
                    Some(ValShape::Scalar(k)) => {
                        if args.len() != 1 {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline: scalar result expects 1 \
                                 arg, got {n}",
                                n = args.len(),
                            )));
                        }
                        scalar_value_to_component(args[0], *k)
                            .map_err(wasmcm_host_api::Error::Invalid)?
                    }
                    Some(ValShape::Aggregate { vt, flat }) => {
                        if args.len() != flat.len() {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline: aggregate result expects \
                                 {want} flat slots, got {got}",
                                want = flat.len(),
                                got = args.len(),
                            )));
                        }
                        // Wall 27: build the ctx unguarded — leaf ops
                        // lock briefly via `with_registry`.
                        let mut resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: None,
                        };
                        let core_vals = marshal::from_host_values(args).map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline: from_host_values: {e}"
                            ))
                        })?;
                        let mut cursor = 0usize;
                        marshal::lift_flat_component_value_memfree(
                            &component_captured,
                            None,
                            vt,
                            &core_vals,
                            &mut cursor,
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline: lift aggregate: {e}"
                            ))
                        })?
                    }
                    Some(ValShape::MemoryMode { vt, flat }) => {
                        if args.len() != flat.len() {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline (memfull): memory-mode \
                                 result expects {want} flat slots, got {got}",
                                want = flat.len(),
                                got = args.len(),
                            )));
                        }
                        let mem_ctx = mem_ctx_captured.as_ref().expect(
                            "MemoryMode task.return synthesized without \
                             HostCallbackMemory — synthesis-time refusal \
                             should have caught this",
                        );
                        // Wall 27: build the ctx unguarded — leaf ops
                        // lock briefly via `with_registry`.
                        let mut resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: None,
                        };
                        let core_vals = marshal::from_host_values(args).map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline (memfull): \
                                 from_host_values: {e}"
                            ))
                        })?;
                        let mut cursor = 0usize;
                        marshal::lift_flat_component_value_memfull(
                            engine_dyn,
                            mem_ctx.memory,
                            mem_ctx.string_encoding,
                            &component_captured,
                            None,
                            vt,
                            &core_vals,
                            &mut cursor,
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline (memfull): lift: {e}"
                            ))
                        })?
                    }
                };
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                drop(reg);
                async_task.lock().set_return_value(value).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon task.return trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func_ext(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon context.get $ty $slot` — read a task-local context
    /// slot.  Signature is `[] -> [ty]` where `ty` is I32 or I64.
    ///
    /// Reads always succeed: an unset slot reads back as zero,
    /// matching the CanonicalABI spec's "context slots start
    /// zero-initialised" contract.
    fn synthesize_context_get_trampoline(
        &mut self,
        ty: wasmcm_ir::ContextValType,
        slot: u32,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let host_ty = context_valtype_to_host(ty);
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: alloc::vec![host_ty],
        };
        let registry = resources.registry.clone();
        let async_task = Arc::clone(&self.async_task);
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Diagnostic entry trace — op=7 for context.get entry.
                trace_record(7, 0, slot, 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    trace_record(8, 0, slot, 0);
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                drop(reg);
                let raw = async_task.lock().get_context(slot);
                // Post-return trace — op=9 with the value we're about
                // to hand back. If this differs from op=2 (inside
                // AsyncTaskTable) something's re-writing it.
                trace_record(9, 0, slot, raw);
                let out = match ty {
                    wasmcm_ir::ContextValType::I32 => {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                        Value::I32(raw as u32 as i32)
                    }
                    wasmcm_ir::ContextValType::I64 => {
                        #[allow(clippy::cast_possible_wrap)]
                        Value::I64(raw as i64)
                    }
                };
                Ok(alloc::vec![out])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon context.set $ty $slot` — write a task-local context
    /// slot.  Signature is `[ty] -> []`.
    fn synthesize_context_set_trampoline(
        &mut self,
        ty: wasmcm_ir::ContextValType,
        slot: u32,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let host_ty = context_valtype_to_host(ty);
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![host_ty],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let async_task = Arc::clone(&self.async_task);
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                if args.len() != 1 {
                    return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                        "canon context.set trampoline: expected 1 arg, got {n}",
                        n = args.len(),
                    )));
                }
                let raw: u64 = match (args[0], ty) {
                    #[allow(clippy::cast_sign_loss)]
                    (Value::I32(v), wasmcm_ir::ContextValType::I32) => u64::from(v as u32),
                    #[allow(clippy::cast_sign_loss)]
                    (Value::I64(v), wasmcm_ir::ContextValType::I64) => v as u64,
                    (other, want) => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "canon context.set trampoline: expected {want:?} arg, \
                             got {other:?}"
                        )));
                    }
                };
                // Diagnostic entry trace — fires BEFORE try_lock so we
                // can distinguish "trampoline was called" from "wall27
                // rejected the entry". Uses op=5 (distinct from the
                // in-store SET at op=1). value_hi channel unused here.
                trace_record(5, 0, slot, raw);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    trace_record(6, 0, slot, raw);
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                drop(reg);
                async_task.lock().set_context(slot, raw);
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon backpressure.inc` — bump the per-instance backpressure
    /// counter.  Signature `[] -> []`.  Guest-observable but no
    /// scheduler consults it in M12c single-task mode.
    fn synthesize_backpressure_inc_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let async_task = Arc::clone(&self.async_task);
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                drop(reg);
                async_task.lock().backpressure_inc();
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon backpressure.dec` — decrement the per-instance
    /// backpressure counter.  Symmetric to
    /// [`Self::synthesize_backpressure_inc_trampoline`].  Decrement
    /// below zero saturates at zero and does NOT trap — the CM
    /// spec's backpressure counter is unsigned, and single-task mode
    /// treats an over-decrement as a benign bookkeeping race.
    fn synthesize_backpressure_dec_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let async_task = Arc::clone(&self.async_task);
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                drop(reg);
                async_task.lock().backpressure_dec();
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// Resolve a `CoreMemIdx` to a runtime [`MemoryHandle`]. Only the
    /// `Origin::Alias -> CoreInstanceExport(CoreMem)` shape is
    /// accepted at M4; any other alias flavour surfaces as
    /// [`RuntimeError::Unsupported`].
    fn resolve_core_mem(
        &mut self,
        component: &Component,
        core_mem: CoreMemIdx,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<MemoryHandle, RuntimeError> {
        let entry = component
            .core_mems
            .get(core_mem.0 as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "canon-opt memory references a core-mem index outside the core-mem space"
                        .into(),
                )
            })?;
        let Origin::Alias(alias_idx) = entry.origin else {
            return Err(RuntimeError::Unsupported(
                "canon-opt memory origin is not a core-instance-export alias at M4".into(),
            ));
        };
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported("canon-opt memory alias index outside the alias space".into())
        })?;
        let (instance_idx, name_id) = match alias {
            Alias::CoreInstanceExport {
                sort,
                instance,
                name,
            } => {
                if !matches!(sort, SortTag::CoreMem) {
                    return Err(RuntimeError::Unsupported(
                        "canon-opt memory alias is not a core-mem alias".into(),
                    ));
                }
                (*instance, *name)
            }
            _ => {
                return Err(RuntimeError::Unsupported(
                    "canon-opt memory alias is not a core-instance-export alias at M4".into(),
                ));
            }
        };
        let src = core_instances.get(instance_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "canon-opt memory alias references an unknown core instance".into(),
            )
        })?;
        let export_name = component.strings.get(name_id).ok_or_else(|| {
            RuntimeError::Unsupported(
                "canon-opt memory alias name missing from the string table".into(),
            )
        })?;
        match src {
            RuntimeCoreInstance::Engine(inst) => self
                .engine
                .instance_export_memory(*inst, export_name)?
                .ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "core instance is missing the memory export '{export_name}' referenced \
                         by a canon lift"
                    )))
                }),
            RuntimeCoreInstance::Inline(inline) => {
                inline.mems.get(export_name).copied().ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "inline core instance has no memory export '{export_name}'"
                    )))
                })
            }
        }
    }

    /// Resolve a core-table into a `TableHandle`, mirroring
    /// `resolve_core_mem`. Only the `Origin::Alias` shape is supported
    /// at this milestone — a `CoreInstanceExport` alias that names a
    /// table export on a source `RuntimeCoreInstance`. Used by the
    /// bag-of-exports form (`SortIdx::CoreTable` in an inline-exports
    /// core instance).
    fn resolve_core_table(
        &mut self,
        component: &Component,
        core_table: CoreTableIdx,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<TableHandle, RuntimeError> {
        let entry = component
            .core_tables
            .get(core_table.0 as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "bag-of-exports table references a core-table index outside the \
                     core-table space"
                        .into(),
                )
            })?;
        let Origin::Alias(alias_idx) = entry.origin else {
            return Err(RuntimeError::Unsupported(
                "bag-of-exports table origin is not a core-instance-export alias at M11".into(),
            ));
        };
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports table alias index outside the alias space".into(),
            )
        })?;
        let (instance_idx, name_id) = match alias {
            Alias::CoreInstanceExport {
                sort,
                instance,
                name,
            } => {
                if !matches!(sort, SortTag::CoreTable) {
                    return Err(RuntimeError::Unsupported(
                        "bag-of-exports table alias is not a core-table alias".into(),
                    ));
                }
                (*instance, *name)
            }
            _ => {
                return Err(RuntimeError::Unsupported(
                    "bag-of-exports table alias is not a core-instance-export alias at M11".into(),
                ));
            }
        };
        let src = core_instances.get(instance_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports table alias references an unknown core instance".into(),
            )
        })?;
        let export_name = component.strings.get(name_id).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports table alias name missing from the string table".into(),
            )
        })?;
        match src {
            RuntimeCoreInstance::Engine(inst) => self
                .engine
                .instance_export_table(*inst, export_name)?
                .ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "core instance is missing the table export '{export_name}' referenced \
                         by a bag-of-exports"
                    )))
                }),
            RuntimeCoreInstance::Inline(inline) => {
                inline.tables.get(export_name).copied().ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "inline core instance has no table export '{export_name}'"
                    )))
                })
            }
        }
    }

    /// Resolve a core-global into a `GlobalHandle`, mirroring
    /// `resolve_core_mem` / `resolve_core_table`.
    fn resolve_core_global(
        &mut self,
        component: &Component,
        core_global: CoreGlobalIdx,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<GlobalHandle, RuntimeError> {
        let entry = component
            .core_globals
            .get(core_global.0 as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "bag-of-exports global references a core-global index outside the \
                     core-global space"
                        .into(),
                )
            })?;
        let Origin::Alias(alias_idx) = entry.origin else {
            return Err(RuntimeError::Unsupported(
                "bag-of-exports global origin is not a core-instance-export alias at M11".into(),
            ));
        };
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports global alias index outside the alias space".into(),
            )
        })?;
        let (instance_idx, name_id) = match alias {
            Alias::CoreInstanceExport {
                sort,
                instance,
                name,
            } => {
                if !matches!(sort, SortTag::CoreGlobal) {
                    return Err(RuntimeError::Unsupported(
                        "bag-of-exports global alias is not a core-global alias".into(),
                    ));
                }
                (*instance, *name)
            }
            _ => {
                return Err(RuntimeError::Unsupported(
                    "bag-of-exports global alias is not a core-instance-export alias at M11".into(),
                ));
            }
        };
        let src = core_instances.get(instance_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports global alias references an unknown core instance".into(),
            )
        })?;
        let export_name = component.strings.get(name_id).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports global alias name missing from the string table".into(),
            )
        })?;
        match src {
            RuntimeCoreInstance::Engine(inst) => self
                .engine
                .instance_export_global(*inst, export_name)?
                .ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "core instance is missing the global export '{export_name}' referenced \
                         by a bag-of-exports"
                    )))
                }),
            RuntimeCoreInstance::Inline(inline) => {
                inline.globals.get(export_name).copied().ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "inline core instance has no global export '{export_name}'"
                    )))
                })
            }
        }
    }

    /// Resolve a canon-opt bag into runtime handles.
    ///
    /// Rejects async / callback / always-task-return opts up front —
    /// those are deferred features that would silently misbehave if
    /// we forwarded them. Also rejects the "memory required but no
    /// realloc" case — every M4 write path that needs memory also
    /// needs an allocator, so we surface that at bind time rather
    /// than crashing on the first string.
    fn resolve_canon_opts(
        &mut self,
        component: &Component,
        opts: &CanonOpts,
        core_instances: &[RuntimeCoreInstance],
        func_ty: &FuncType,
        component_for_layout: &Component,
    ) -> Result<ResolvedCanonOpts, RuntimeError> {
        // M12c (2026-07-26): relax `opts.async_` and
        // `opts.always_task_return` for the same-task synchronous case.
        // Both bits are accepted at bind time — the lift/lower still
        // takes the standard scalar/aggregate marshalling path; if the
        // guest body invokes `task.return`, the value ends up in
        // `TaskState.return_value` (see
        // `Runtime::synthesize_task_return_trampoline`) and the host-
        // facing caller pulls it via
        // `RuntimeInstance::take_task_return`.
        //
        // M12e-beta.2 (2026-07-26): also relax `opts.callback`. The
        // callback opt names a core func the runtime will invoke when
        // the lifted async task completes; beta.2 resolves the handle
        // at bind time and exposes it to the host caller via
        // [`RuntimeInstance::invoke_lift_callback`] so a scheduler-
        // aware embedder can wire it to `spawn_with_callback`'s
        // on-complete hook. Fully-automatic invocation from the
        // scheduler's completion path is deferred to a follow-up
        // (needs an engine-handle capture the current callback
        // surface doesn't thread — see the beta.2 docs).
        let callback = match opts.callback {
            Some(cb_idx) => Some(self.resolve_core_func(component, cb_idx, core_instances)?),
            None => None,
        };

        let memory = match opts.memory {
            Some(idx) => Some(self.resolve_core_mem(component, idx, core_instances)?),
            None => None,
        };
        let realloc = match opts.realloc {
            Some(idx) => Some(self.resolve_core_func(component, idx, core_instances)?),
            None => None,
        };
        let post_return = match opts.post_return {
            Some(idx) => Some(self.resolve_core_func(component, idx, core_instances)?),
            None => None,
        };

        // M3 review P0 #6: a scalar-only signature whose flat-param
        // count exceeds `MAX_FLAT_PARAMS` also spills to memory (the
        // spec's "indirect params" convention). We surface that with a
        // dedicated diagnostic so the caller sees "scalar signature
        // exceeds the flat cap" rather than the generic
        // aggregate-flavoured error — otherwise a well-formed guest
        // with 17 scalar params and no memory opts produces an
        // opaque wasmtime signature mismatch further down.
        let params_flat_count = {
            let mut n = 0usize;
            for (_, vt) in &func_ty.params {
                n += marshal::flatten_vt(component_for_layout, vt)?.len();
            }
            n
        };
        let scalars_only = func_ty
            .params
            .iter()
            .all(|(_, vt)| matches!(vt, ValType::Prim(p) if is_scalar_prim(*p)))
            && func_ty
                .result
                .as_ref()
                .is_none_or(|vt| matches!(vt, ValType::Prim(p) if is_scalar_prim(*p)));
        if scalars_only
            && params_flat_count > wasmcm_canonical::MAX_FLAT_PARAMS
            && (memory.is_none() || realloc.is_none())
        {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "canon lift's scalar signature exceeds the flat-param cap ({params_flat_count} \
                 flat slots > MAX_FLAT_PARAMS={cap}) — the spec requires memory-mode \
                 marshalling but no (memory)/(realloc) canon opts were declared",
                cap = wasmcm_canonical::MAX_FLAT_PARAMS,
            )));
        }

        // Bind-time canonical-opt sufficiency check. Split into
        // memory-vs-realloc because the two live-load into guest
        // memory on different sides of the call:
        //
        // - `(memory M)` is required whenever ANY param OR result
        //   needs memory-mode marshalling (host must read/write guest
        //   bytes at all).
        // - `(realloc R)` is only required when a PARAM needs host-
        //   allocated space in guest memory — the host writes the
        //   params tuple in via realloc. For memory-mode RESULTS the
        //   guest allocates its own buffer and hands the host a
        //   pointer; `post-return` releases it. No host realloc needed
        //   on the results-only path — that's the wit-bindgen shape
        //   `() -> string` with `(memory M) string-encoding=E
        //   (post-return N)` and no realloc.
        let needs_memory = func_signature_needs_memory(component_for_layout, func_ty)?;
        if needs_memory && memory.is_none() {
            return Err(RuntimeError::Unsupported(
                "canon lift declares aggregate/string/list params or results but does not \
                 supply a (memory) canon opt"
                    .into(),
            ));
        }
        let needs_realloc = func_params_need_realloc(component_for_layout, func_ty)?;
        if needs_realloc && realloc.is_none() {
            return Err(RuntimeError::Unsupported(
                "canon lift's params require host-allocated storage in guest memory \
                 (aggregate/string/list param, or params spill past the flat cap) but \
                 no (realloc) canon opt was declared"
                    .into(),
            ));
        }

        Ok(ResolvedCanonOpts {
            memory,
            realloc,
            post_return,
            string_encoding: opts.string_encoding,
            callback,
            // M12c call-export follow-up: capture the two bits that
            // signal an async lift. `call_export_core` uses this flag
            // to branch into the async dispatch loop. Both bits are
            // accepted at bind time (M12c relaxation above) but only
            // the async lift path knows how to marshal the packed
            // status word the guest returns.
            async_lift: opts.async_ || opts.always_task_return,
        })
    }
}

/// The 12 scalar Component-Model value families the canon-lower
/// trampoline knows how to lift/lower without spilling to memory.
/// Aggregate signatures — records / tuples / variants / options /
/// results / enums / flags / own / borrow whose transitive flat form
/// is memory-free — take the [`ValShape::Aggregate`] path added for
/// holdout-3; see [`component_func_ty_to_core`] for how the
/// per-param / result flat sequences merge into the emitted core
/// [`wasmcm_host_api::FuncType`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum ScalarKind {
    Bool,
    S8,
    U8,
    S16,
    U16,
    S32,
    U32,
    S64,
    U64,
    F32,
    F64,
    Char,
}

/// Classify a component `ValType` into a [`ScalarKind`] or refuse. Used
/// at synthesis time to precompute the trampoline's per-arg kind list.
///
/// Wall 10b follow-through: chases [`ValType::Ref`] through the outer
/// component's type space to a leaf [`DefValType::Prim`] whenever the
/// alias chain ultimately points at a scalar. A wit `type instant =
/// u64` declaration surfaces here as `Ref(TypeIdx(K))` where
/// `types[K]` is `Defined(Prim(U64))`; without the chase the scalar-
/// only bridge refuses the Ref and the canon-lower host-callback wire
/// fails synthesis with a diagnostic that reads like a shape gap even
/// though the underlying type is a plain u64.
fn scalar_kind_of(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<ScalarKind, RuntimeError> {
    let prim = match vt {
        ValType::Prim(p) => *p,
        ValType::Ref(idx) => {
            // Interface-local overrides win over the outer type space.
            // Instance-type-body Refs point at the interface's LOCAL
            // type space; the outer's `types_by_idx` at the same
            // numeric index is an unrelated slot, and a multi-shim
            // WAC composition routinely mints outer scalars (a
            // resource's `own(u64)` rep, a `type instant = u64` alias
            // chain) at low indices that collide with an interface-
            // local aggregate (record / variant / result). Falling
            // through to the outer's `resolve_type_def` — which does
            // NOT chase interface-local — silently reclassifies a
            // memory-mode result as `Scalar(U64)` and the trampoline
            // builds a core-Wasm signature that drops the CM retptr
            // the shim was compiled to hand over. Route the
            // resolution through the same two-tier chaser the
            // aggregate / memory-mode walkers use so scalar
            // classification honours the same override.
            let resolved =
                marshal::resolve_local_or_outer_public(component, local_types, *idx)
                    .ok()
                    .map(|cow| cow.into_owned());
            match resolved {
                Some(TypeDef::Defined(DefValType::Prim(p))) => p,
                other => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "canon-lower trampoline: Ref({idx:?}) does not resolve to a scalar \
                         Prim (chased to {other:?}); aggregate / handle types would spill \
                         through the target module's memory — the scalar-only bridge does \
                         not carry that plumbing"
                    )));
                }
            }
        }
    };
    match prim {
        PrimValType::Bool => Ok(ScalarKind::Bool),
        PrimValType::S8 => Ok(ScalarKind::S8),
        PrimValType::U8 => Ok(ScalarKind::U8),
        PrimValType::S16 => Ok(ScalarKind::S16),
        PrimValType::U16 => Ok(ScalarKind::U16),
        PrimValType::S32 => Ok(ScalarKind::S32),
        PrimValType::U32 => Ok(ScalarKind::U32),
        PrimValType::S64 => Ok(ScalarKind::S64),
        PrimValType::U64 => Ok(ScalarKind::U64),
        PrimValType::F32 => Ok(ScalarKind::F32),
        PrimValType::F64 => Ok(ScalarKind::F64),
        PrimValType::Char => Ok(ScalarKind::Char),
        PrimValType::String | PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
            alloc::format!("canon-lower trampoline: scalar-only bridge refuses {prim:?}"),
        )),
    }
}

/// Holdout-3 widening: the shape a canon-lower parameter or result
/// takes on the flat wire.
///
/// Every arm here is memory-free: the trampoline in
/// [`Runtime::mint_host_callback_handle`] can lift / lower the value
/// against the wire without reaching into guest linear memory.
///
/// - [`ValShape::Scalar`] — one of the twelve historical prim arms
///   ([`ScalarKind`]).  Path unchanged; the fast wire from Wall 10
///   still dominates.
/// - [`ValShape::Aggregate`] — a record / tuple / variant / option /
///   result / enum / flags / own / borrow whose transitive flat form
///   uses only i32 / i64 / f32 / f64 slots.  Lift / lower recurses
///   through
///   [`crate::marshal::lift_flat_component_value_memfree`] /
///   [`crate::marshal::lower_flat_component_value_memfree`].
///
/// Aggregate arms whose flat form injects a `(ptr, len)` pair —
/// `string`, `list<T>`, or any aggregate that transitively contains
/// them — still refuse at synthesis time.  See
/// [`Runtime::mint_host_callback_handle`] for why: the closure has no
/// engine handle, so lifting a string / list would need a wider
/// architectural refactor.
#[derive(Clone, Debug)]
enum ValShape {
    Scalar(ScalarKind),
    /// A memory-free aggregate.  The owned `ValType` is captured so
    /// the call-time walker can drive lift / lower without
    /// re-consulting the outer canon-lower plumbing; the precomputed
    /// `flat` sequence is what feeds into the emitted
    /// [`wasmcm_host_api::FuncType`].
    Aggregate {
        vt: ValType,
        flat: Vec<wasmcm_host_api::ValType>,
    },
    /// A memory-mode leaf or aggregate — `string`, `list<T>`, or any
    /// aggregate whose transitive flat form includes one of those
    /// leaves.  The trampoline can only lift / lower this shape when
    /// the [`ImportedInstance::HostCallback`] slot supplies a
    /// [`HostCallbackMemory`] context; otherwise synthesis refuses
    /// with a diagnostic that names the offending leaf.
    ///
    /// Holdout-3 memory-mode follow-up: introduced alongside
    /// [`HostFuncCallbackExt`] to close the string / list gap left by
    /// the initial holdout-3 landing.  See
    /// [`Runtime::mint_host_callback_handle_with_local`] for the
    /// synthesis-time dispatch.
    MemoryMode {
        vt: ValType,
        flat: Vec<wasmcm_host_api::ValType>,
    },
}

/// Classify a component `ValType` for the canon-lower trampoline.
/// Scalars still take the [`scalar_kind_of`] fast path; every other
/// admissible shape rides [`ValShape::Aggregate`] with a precomputed
/// flat-type sequence so the closure can build the core
/// [`wasmcm_host_api::FuncType`] without re-flattening at call time.
///
/// `local_types` (optional) overrides `ValType::Ref` resolution
/// against the interface's own type space; see
/// [`resolve_interface_func_slot`] for where it comes from.
///
/// Refuses on any shape whose flat form requires guest memory
/// (`string`, `list<T>`, or aggregates transitively containing them).
fn val_shape_of(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<ValShape, RuntimeError> {
    // Scalar fast path — every prim leaf continues through
    // [`scalar_kind_of`], including a `type instant = u64` alias
    // chase to a Prim leaf.  Failure here means either a `string` /
    // `error-context` prim (both refused for the same reason as
    // before) or a non-scalar Ref — the latter falls through to the
    // memfree-aggregate check.
    if let Ok(k) = scalar_kind_of(component, local_types, vt) {
        return Ok(ValShape::Scalar(k));
    }
    if marshal::is_flat_only_type(component, local_types, vt)? {
        let flat_types = marshal::flatten_vt_local(component, local_types, vt)?;
        let core_flat = flat_types
            .into_iter()
            .map(core_flat_to_host_valtype)
            .collect::<Vec<_>>();
        return Ok(ValShape::Aggregate {
            vt: vt.clone(),
            flat: core_flat,
        });
    }
    // Holdout-3 memory-mode follow-up: `string` / `list<T>` (and any
    // aggregate transitively containing them) also have a bounded
    // flat form (`string` = `[i32,i32]`, `list<T>` = `[i32,i32]`,
    // records / tuples / etc. concatenate their field flats).  The
    // trampoline can lift / lower this shape as long as the caller
    // supplies a [`HostCallbackMemory`] context.  Refuse
    // `error-context` here — it's tracked on a separate wire
    // (M12a) and does not benefit from the string/list widening.
    if contains_error_context(component, local_types, vt)? {
        return Err(RuntimeError::Unsupported(alloc::format!(
            "canon-lower trampoline: value type {vt:?} contains \
             `error-context`, which is deferred to M12a"
        )));
    }
    // Attempt to compute the flat form; if it succeeds the trampoline
    // can dispatch it through the memory-mode walker.  If
    // `flatten_vt_local` refuses (e.g. an inner Own / Borrow whose
    // target ordinal is not resolvable), surface a clean diagnostic.
    let flat_types = marshal::flatten_vt_local(component, local_types, vt)?;
    let core_flat = flat_types
        .into_iter()
        .map(core_flat_to_host_valtype)
        .collect::<Vec<_>>();
    Ok(ValShape::MemoryMode {
        vt: vt.clone(),
        flat: core_flat,
    })
}

/// Does the value type transitively contain `error-context`?
/// [`val_shape_of`] refuses those at synthesis time because the
/// canonical wire for `error-context` involves the runtime's
/// component-scoped context table, which the memory-mode walkers
/// do not touch (see M12a for the separate follow-up).
/// Same cycle-guard rationale as [`crate::marshal::flatten_vt_local`]:
/// the pre-fix walker would blow the guest stack when a cross-scope
/// `Alias::InstanceExport` projection substituted an outer Ref that
/// looped back to itself, so every entry to a `ValType::Ref` records
/// the resolved slot in a per-call visited set and refuses on a
/// duplicate. See [`crate::marshal::recursion_error`] for the shape
/// of the error surface. `contains_error_context` runs at synthesis
/// time so a `RangeError` here is diagnosed under
/// `resolve_canon_opts`, not just at value dispatch.
fn contains_error_context(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<bool, RuntimeError> {
    let mut visited: alloc::collections::BTreeSet<(bool, u32)> =
        alloc::collections::BTreeSet::new();
    contains_error_context_guarded(component, local_types, vt, &mut visited)
}

fn contains_error_context_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    visited: &mut alloc::collections::BTreeSet<(bool, u32)>,
) -> Result<bool, RuntimeError> {
    if visited.len() > TYPE_WALK_RECURSION_DEPTH_CAP {
        return Err(type_walk_depth_error());
    }
    match vt {
        ValType::Prim(PrimValType::ErrorContext) => Ok(true),
        ValType::Prim(_) => Ok(false),
        ValType::Ref(idx) => {
            let is_local = local_types
                .and_then(|lts| lts.get(idx.0 as usize))
                .and_then(Option::as_ref)
                .is_some();
            if !visited.insert((is_local, idx.0)) {
                // Site marker: contains_error_context walker (distinct from
                // type_needs_memory_guarded which uses the same error ctor).
                let mut e = type_walk_recursion_error(*idx);
                if let RuntimeError::Unsupported(ref mut m) = e {
                    m.push_str(" [site=contains_error_context]");
                }
                return Err(e);
            }
            let td = marshal::resolve_local_or_outer_public(component, local_types, *idx)?;
            let out = match td.as_ref() {
                TypeDef::Defined(dvt) => {
                    contains_error_context_def_guarded(component, local_types, dvt, visited)
                }
                _ => Ok(false),
            };
            visited.remove(&(is_local, idx.0));
            out
        }
    }
}

fn contains_error_context_def_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    dvt: &DefValType,
    visited: &mut alloc::collections::BTreeSet<(bool, u32)>,
) -> Result<bool, RuntimeError> {
    if visited.len() > TYPE_WALK_RECURSION_DEPTH_CAP {
        return Err(type_walk_depth_error());
    }
    match dvt {
        DefValType::Prim(PrimValType::ErrorContext) => Ok(true),
        DefValType::Prim(_) => Ok(false),
        DefValType::Record(fields) => {
            for f in fields {
                if contains_error_context_guarded(component, local_types, &f.ty, visited)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        DefValType::Tuple(elements) => {
            for e in elements {
                if contains_error_context_guarded(component, local_types, e, visited)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        DefValType::Variant(cases) => {
            for c in cases {
                if let Some(p) = &c.ty {
                    if contains_error_context_guarded(component, local_types, p, visited)? {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        }
        DefValType::Option(inner) => {
            contains_error_context_guarded(component, local_types, inner, visited)
        }
        DefValType::Result { ok, err } => {
            if let Some(v) = ok {
                if contains_error_context_guarded(component, local_types, v, visited)? {
                    return Ok(true);
                }
            }
            if let Some(v) = err {
                if contains_error_context_guarded(component, local_types, v, visited)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        DefValType::List(inner) => {
            contains_error_context_guarded(component, local_types, inner, visited)
        }
        _ => Ok(false),
    }
}

const fn core_flat_to_host_valtype(
    f: wasmcm_canonical::CoreFlatType,
) -> wasmcm_host_api::ValType {
    match f {
        wasmcm_canonical::CoreFlatType::I32 => wasmcm_host_api::ValType::I32,
        wasmcm_canonical::CoreFlatType::I64 => wasmcm_host_api::ValType::I64,
        wasmcm_canonical::CoreFlatType::F32 => wasmcm_host_api::ValType::F32,
        wasmcm_canonical::CoreFlatType::F64 => wasmcm_host_api::ValType::F64,
    }
}

/// Build the wasmcm-host-api core [`wasmcm_host_api::FuncType`] for a
/// canon-lower target's CM func signature, alongside the per-param /
/// result [`ValShape`] classification the trampoline needs at call
/// time.
///
/// Holdout-3: widened past the scalar-only ceiling.  Params / results
/// whose transitive flat form is memory-free (records / tuples /
/// variants / options / results / enums / flags / own / borrow) also
/// flow through, with each aggregate contributing its full flat
/// sequence to the emitted [`wasmcm_host_api::FuncType`].  `string` /
/// `list<T>` / any aggregate holding one is classified as
/// [`ValShape::MemoryMode`] and rides the widened memfull trampoline.
///
/// M7 wall #1 (retptr protocol): the emitted core signature honours
/// the canonical-ABI `flatten_functype(opts, ft, 'lower')` spill rule.
/// When the concatenated result flat sequence exceeds
/// [`wasmcm_canonical::MAX_FLAT_RESULTS`] the results are moved out
/// of the return-value list and reported through a synthetic `i32`
/// retptr appended to the params, matching the shim shape wit-
/// component / wit-bindgen emit for a canon-lowered import whose
/// result does not fit into a single flat slot. The
/// [`LowerCoreSignature::results_spilled`] flag tells the trampoline
/// body to write the returned [`ComponentValue`] into guest memory
/// at the caller-supplied retptr rather than onto the flat wire.
///
/// The mirror rule for a params-side overflow (all params collapse
/// into a single `[i32]` retptr into a tuple in guest memory) is
/// classified with [`LowerCoreSignature::params_spilled`]; the
/// current memfull trampoline body refuses that shape with a clean
/// diagnostic — result-spill is the immediate M7 unblock.
fn component_func_ty_to_core(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    ty: &wasmcm_ir::FuncType,
) -> Result<LowerCoreSignature, RuntimeError> {
    let mut params_flat = Vec::with_capacity(ty.params.len());
    let mut param_shapes = Vec::with_capacity(ty.params.len());
    for (_, vt) in &ty.params {
        let shape = val_shape_of(component, local_types, vt)?;
        match &shape {
            ValShape::Scalar(k) => params_flat.push(core_valtype_of(*k)),
            ValShape::Aggregate { flat, .. } | ValShape::MemoryMode { flat, .. } => {
                params_flat.extend_from_slice(flat);
            }
        }
        param_shapes.push(shape);
    }
    let (results_flat, result_shape) = match &ty.result {
        None => (Vec::new(), None),
        Some(vt) => {
            let shape = val_shape_of(component, local_types, vt)?;
            let flat: Vec<wasmcm_host_api::ValType> = match &shape {
                ValShape::Scalar(k) => alloc::vec![core_valtype_of(*k)],
                ValShape::Aggregate { flat, .. } | ValShape::MemoryMode { flat, .. } => {
                    flat.clone()
                }
            };
            (flat, Some(shape))
        }
    };
    // Canonical-ABI `flatten_functype(opts, ft, 'lower')` spill rules
    // (`CanonicalABI.md` §Flattening):
    //   if len(flat_params)  > MAX_FLAT_PARAMS:  flat_params  = [i32]
    //   if len(flat_results) > MAX_FLAT_RESULTS: flat_params += [i32]
    //                                            flat_results = []
    // Both retptrs are `i32` pointers into the caller's linear memory;
    // the memfull trampoline body dereferences them against
    // `HostCallbackMemory::memory` at call time.
    let params_spilled = params_flat.len() > wasmcm_canonical::MAX_FLAT_PARAMS;
    let results_spilled = results_flat.len() > MAX_FLAT_RESULTS;
    let (core_params, core_results) = {
        let mut cp: Vec<wasmcm_host_api::ValType> = if params_spilled {
            alloc::vec![wasmcm_host_api::ValType::I32]
        } else {
            params_flat
        };
        let cr: Vec<wasmcm_host_api::ValType> = if results_spilled {
            cp.push(wasmcm_host_api::ValType::I32);
            Vec::new()
        } else {
            results_flat
        };
        (cp, cr)
    };
    Ok(LowerCoreSignature {
        core_ty: wasmcm_host_api::FuncType {
            params: core_params,
            results: core_results,
        },
        param_shapes,
        result_shape,
        params_spilled,
        results_spilled,
    })
}

/// Return shape of [`component_func_ty_to_core`]. The `core_ty` is
/// what the engine sees on the wire (already retptr-adjusted per the
/// canon-lower spill rules); `param_shapes` / `result_shape` describe
/// the CM-level view the trampoline body needs to lift/lower against.
/// The `*_spilled` flags identify which retptr(s) are appended to
/// `core_ty.params`, so the trampoline can carve them off before
/// walking the per-param shape list.
struct LowerCoreSignature {
    core_ty: wasmcm_host_api::FuncType,
    param_shapes: Vec<ValShape>,
    result_shape: Option<ValShape>,
    params_spilled: bool,
    results_spilled: bool,
}

/// Does any [`ValShape`] in this iterator require guest memory
/// access?  Used at trampoline synthesis time to decide between the
/// classic [`HostFuncCallback`] path and the widened
/// [`HostFuncCallbackExt`] path that carries a `&dyn HostEngine`.
fn any_shape_needs_memory<'a>(shapes: impl IntoIterator<Item = &'a ValShape>) -> bool {
    shapes.into_iter().any(|s| matches!(s, ValShape::MemoryMode { .. }))
}

/// Resolve the core-Wasm value type a resource type's declared `rep`
/// flattens to. Consumed by the `canon resource.new` / `canon resource.rep`
/// trampoline synthesis to shape the callback's host-facing arg /
/// result vectors.
///
/// The CM spec's `resourcetype` grammar names the rep as a core valtype
/// (`i32` in every known component today, but we honour whatever the
/// component declared). `V128` / `FuncRef` / `ExternRef` reps have no
/// sensible `Value` mapping and refuse here at synthesis time.
fn resource_rep_core_ty(
    component: &Component,
    target: TypeIdx,
) -> Result<wasmcm_host_api::ValType, RuntimeError> {
    let rep = match resolve_type_def(component, target) {
        Some(TypeDef::Resource(ResourceType::Defined(dr))) => dr.rep,
        // Imported / abstract resources have no rep the runtime can see;
        // they should never appear as the target of a `canon
        // resource.new` (guest can only mint handles it defined). The
        // validator would catch this, but be defensive.
        _ => {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "canon-resource trampoline: type_idx={:?} does not resolve to a \
                 component-defined resource — imported / abstract resources have no \
                 declared rep and cannot back `canon resource.new`",
                target.0,
            )));
        }
    };
    match rep {
        wasmcm_ir::CoreValType::I32 => Ok(wasmcm_host_api::ValType::I32),
        wasmcm_ir::CoreValType::I64 => Ok(wasmcm_host_api::ValType::I64),
        wasmcm_ir::CoreValType::F32 => Ok(wasmcm_host_api::ValType::F32),
        wasmcm_ir::CoreValType::F64 => Ok(wasmcm_host_api::ValType::F64),
        other => Err(RuntimeError::Unsupported(alloc::format!(
            "canon-resource trampoline: type_idx={:?} declares rep {other:?} — only \
             I32/I64/F32/F64 reps are wired at this milestone",
            target.0,
        ))),
    }
}

/// Extract the single `rep`-typed [`Value`] arg from a resource-canon
/// trampoline's callback and normalise it to a `u64` for storage in the
/// [`ResourceTable`]. F32 / F64 reps are bit-cast to their integer
/// representation so the table stays type-erased.
fn read_rep_arg(args: &[Value], rep_ty: wasmcm_host_api::ValType) -> Result<u64, String> {
    match (args, rep_ty) {
        #[allow(clippy::cast_sign_loss)]
        ([Value::I32(x)], wasmcm_host_api::ValType::I32) => Ok(u64::from(*x as u32)),
        #[allow(clippy::cast_sign_loss)]
        ([Value::I64(x)], wasmcm_host_api::ValType::I64) => Ok(*x as u64),
        ([Value::F32(x)], wasmcm_host_api::ValType::F32) => Ok(u64::from(x.to_bits())),
        ([Value::F64(x)], wasmcm_host_api::ValType::F64) => Ok(x.to_bits()),
        _ => Err(alloc::format!(
            "canon-resource trampoline: expected one {rep_ty:?} arg, got {args:?}"
        )),
    }
}

/// Inverse of [`read_rep_arg`]: recover a [`Value`] result from the
/// `u64` stored in the resource table.
fn rep_value_to_core(rep: u64, rep_ty: wasmcm_host_api::ValType) -> Value {
    match rep_ty {
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        wasmcm_host_api::ValType::I32 => Value::I32(rep as u32 as i32),
        #[allow(clippy::cast_possible_wrap)]
        wasmcm_host_api::ValType::I64 => Value::I64(rep as i64),
        #[allow(clippy::cast_possible_truncation)]
        wasmcm_host_api::ValType::F32 => Value::F32(f32::from_bits(rep as u32)),
        wasmcm_host_api::ValType::F64 => Value::F64(f64::from_bits(rep)),
        // The other core valtypes are refused up front by
        // `resource_rep_core_ty`; hitting them here means a synthesis-
        // time invariant was violated.
        _ => Value::I32(0),
    }
}

/// Extract the single `[handle: i32]` arg from a resource-canon
/// trampoline's callback and return it as a [`ResourceHandle`].
fn read_handle_arg(args: &[Value]) -> Result<ResourceHandle, String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(h)] => Ok(ResourceHandle::new(*h as u32)),
        _ => Err(alloc::format!(
            "canon-resource trampoline: expected one i32 handle arg, got {args:?}"
        )),
    }
}

/// Extract a single `[handle: i32]` arg as a bare `u32` — used by the
/// M12a error-context canon trampolines whose handles are plain
/// integer slot indices rather than the generation-checked
/// [`ResourceHandle`] shape.
fn read_handle_u32_arg(args: &[Value]) -> Result<u32, String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(h)] => Ok(*h as u32),
        _ => Err(alloc::format!(
            "canon error-context trampoline: expected one i32 handle arg, got {args:?}"
        )),
    }
}

/// M12b: extract the single `[handle: i32]` arg from a future-canon
/// trampoline. Returns the raw u32 the future table decodes (the
/// low bit selects readable vs writable end — see
/// [`FutureTable::unpack`]).
fn read_future_handle_arg(args: &[Value]) -> Result<u32, String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(h)] => Ok(*h as u32),
        _ => Err(alloc::format!(
            "canon-future trampoline: expected one i32 handle arg, got {args:?}"
        )),
    }
}

/// Extract a `[ptr: i32, len: i32]` pair from a canon trampoline's
/// callback arg vector.  Used by the M12a error-context `new` /
/// `debug-message` trampolines whose signatures pack a (ptr, len) or
/// (handle, out_ptr) pair.
fn read_ptr_len_args(args: &[Value]) -> Result<(u32, u32), String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(a), Value::I32(b)] => Ok((*a as u32, *b as u32)),
        _ => Err(alloc::format!(
            "canon error-context trampoline: expected two i32 args, got {args:?}"
        )),
    }
}

/// M12b: extract `[handle: i32, address: i32]` args from a
/// future.read / future.write trampoline. The address is captured
/// for a documented tier-A trap; it does not participate in the
/// state-machine transition.
fn read_future_read_write_args(args: &[Value]) -> Result<(u32, u32), String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(h), Value::I32(a)] => Ok((*h as u32, *a as u32)),
        _ => Err(alloc::format!(
            "canon-future trampoline: expected [handle:i32, address:i32], got {args:?}"
        )),
    }
}

/// M12e-alpha: extract a single `[set_handle: i32]` arg for
/// `waitable-set.drop`.
fn read_waitable_set_handle_arg(args: &[Value]) -> Result<u32, String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(h)] => Ok(*h as u32),
        _ => Err(alloc::format!(
            "canon waitable-set trampoline: expected one i32 handle arg, got {args:?}"
        )),
    }
}

/// M12d: extract the single `[handle: i32]` arg from a stream-canon
/// trampoline. Returns the raw u32 the stream table decodes (low bit
/// selects readable vs writable end — see [`StreamTable::unpack`]).
fn read_stream_handle_arg(args: &[Value]) -> Result<u32, String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(h)] => Ok(*h as u32),
        _ => Err(alloc::format!(
            "canon-stream trampoline: expected one i32 handle arg, got {args:?}"
        )),
    }
}

/// M12e-alpha: extract `[set: i32, address: i32]` args for
/// `waitable-set.poll` / `waitable-set.wait`. The address is where
/// the beta scheduler will write the 8-byte event payload — alpha
/// ignores it (poll always emits NONE, wait traps before writing).
fn read_waitable_set_mem_args(args: &[Value]) -> Result<(u32, u32), String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(s), Value::I32(a)] => Ok((*s as u32, *a as u32)),
        _ => Err(alloc::format!(
            "canon waitable-set trampoline: expected [set:i32, address:i32], got {args:?}"
        )),
    }
}

/// M12d: extract `[handle: i32, ptr: i32, len: i32]` args from a
/// stream.read / stream.write trampoline. The ptr + len are captured
/// for the documented tier-A behaviour (payload lift/lower against
/// guest memory is deferred); they do not participate in the
/// state-machine transition today.
fn read_stream_read_write_args(args: &[Value]) -> Result<(u32, u32, u32), String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(h), Value::I32(p), Value::I32(l)] => {
            Ok((*h as u32, *p as u32, *l as u32))
        }
        _ => Err(alloc::format!(
            "canon-stream trampoline: expected [handle:i32, ptr:i32, len:i32], got {args:?}"
        )),
    }
}

/// M12e-alpha: extract `[waitable: i32, set: i32]` args for
/// `waitable.join`.
fn read_waitable_join_args(args: &[Value]) -> Result<(u32, u32), String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(w), Value::I32(s)] => Ok((*w as u32, *s as u32)),
        _ => Err(alloc::format!(
            "canon waitable.join trampoline: expected [waitable:i32, set:i32], got {args:?}"
        )),
    }
}

/// M12d: pack a `(count, status)` pair into the CM canonical-ABI
/// `{count, status}` bit-packed i32 word (`CanonicalABI.md`
/// §Streams). Layout: low 4 bits carry the status enum; high 28 bits
/// carry the item count. Chosen to match wasmtime's stream-return
/// packing so the wire behaviour is spec-adjacent even though tier A
/// only ever emits COMPLETED / CLOSED / BLOCKED. The 28-bit ceiling
/// (~268M items per op) is far above the tier-A default ring
/// capacity; a widened tier that reports > 2^28 items would need to
/// segment the return.
#[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
pub(crate) fn pack_stream_result(count: u32, status: u8) -> i32 {
    let masked_status = u32::from(status) & 0x0F;
    // Cap count at 28 bits to defend the packing invariant.
    let clamped_count = count.min((1u32 << 28) - 1);
    ((clamped_count << 4) | masked_status) as i32
}

/// Canonical-ABI status word returned by stream.read / stream.write /
/// stream.cancel-* per CM `CanonicalABI.md` §Streams. Tier A only
/// ever emits COMPLETED (cancel), CLOSED (drained-and-writer-dropped
/// read), and BLOCKED (writer-alive-empty-buffer read OR
/// buffer-full write).
#[allow(dead_code)]
pub(crate) mod stream_status {
    /// The op completed synchronously — items were transferred (or the
    /// cancellation observed). Tier-A cancel arms return this.
    pub(crate) const COMPLETED: u8 = 0;
    /// The far end has dropped and the buffer is fully drained — no
    /// further items will arrive. A tier-A guest-side stream.read on
    /// a drained-and-writer-dropped slot returns this.
    pub(crate) const CLOSED: u8 = 1;
    /// The op could not complete synchronously and would block — the
    /// buffer is empty (for a read) or full (for a write). Tier A
    /// emits this on the guest-side trampoline when there is no
    /// payload to observe and the far end is still alive; the CM spec
    /// has the scheduler unblock this, tier A has no scheduler.
    pub(crate) const BLOCKED: u8 = 2;
    /// The op was cancelled. Reserved for tier B (real cancellation
    /// paths); tier A cancel arms return COMPLETED.
    pub(crate) const CANCELLED: u8 = 3;
}

/// Which core-Wasm value type a Component-Model scalar arm flattens to
/// per `CanonicalABI.md` §Flattening. Used both by
/// [`component_func_ty_to_core`] and by the trampoline arms.
const fn core_valtype_of(k: ScalarKind) -> wasmcm_host_api::ValType {
    match k {
        ScalarKind::Bool
        | ScalarKind::S8
        | ScalarKind::U8
        | ScalarKind::S16
        | ScalarKind::U16
        | ScalarKind::S32
        | ScalarKind::U32
        | ScalarKind::Char => wasmcm_host_api::ValType::I32,
        ScalarKind::S64 | ScalarKind::U64 => wasmcm_host_api::ValType::I64,
        ScalarKind::F32 => wasmcm_host_api::ValType::F32,
        ScalarKind::F64 => wasmcm_host_api::ValType::F64,
    }
}

/// M12c: map a [`wasmcm_ir::ContextValType`] to the corresponding
/// host-api core [`wasmcm_host_api::ValType`].  The wire only admits
/// I32 / I64 for `context.get` / `context.set`.
const fn context_valtype_to_host(
    ty: wasmcm_ir::ContextValType,
) -> wasmcm_host_api::ValType {
    match ty {
        wasmcm_ir::ContextValType::I32 => wasmcm_host_api::ValType::I32,
        wasmcm_ir::ContextValType::I64 => wasmcm_host_api::ValType::I64,
    }
}

/// Lift a core-Wasm [`Value`] into a [`ComponentValue`] per the scalar
/// arm's canonical-ABI rules. Refuses on discriminant mismatch.
fn scalar_value_to_component(v: Value, k: ScalarKind) -> Result<ComponentValue, String> {
    match (v, k) {
        (Value::I32(x), ScalarKind::Bool) => Ok(ComponentValue::Bool(x != 0)),
        #[allow(clippy::cast_possible_truncation)]
        (Value::I32(x), ScalarKind::S8) => Ok(ComponentValue::S8(x as i8)),
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        (Value::I32(x), ScalarKind::U8) => Ok(ComponentValue::U8(x as u32 as u8)),
        #[allow(clippy::cast_possible_truncation)]
        (Value::I32(x), ScalarKind::S16) => Ok(ComponentValue::S16(x as i16)),
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        (Value::I32(x), ScalarKind::U16) => Ok(ComponentValue::U16(x as u32 as u16)),
        (Value::I32(x), ScalarKind::S32) => Ok(ComponentValue::S32(x)),
        #[allow(clippy::cast_sign_loss)]
        (Value::I32(x), ScalarKind::U32) => Ok(ComponentValue::U32(x as u32)),
        (Value::I32(x), ScalarKind::Char) => {
            #[allow(clippy::cast_sign_loss)]
            let raw = x as u32;
            char::from_u32(raw)
                .ok_or_else(|| {
                    alloc::format!(
                        "canon-lower trampoline: i32=0x{raw:08x} is not a valid Unicode \
                     scalar value"
                    )
                })
                .map(ComponentValue::Char)
        }
        (Value::I64(x), ScalarKind::S64) => Ok(ComponentValue::S64(x)),
        #[allow(clippy::cast_sign_loss)]
        (Value::I64(x), ScalarKind::U64) => Ok(ComponentValue::U64(x as u64)),
        (Value::F32(x), ScalarKind::F32) => Ok(ComponentValue::F32(x)),
        (Value::F64(x), ScalarKind::F64) => Ok(ComponentValue::F64(x)),
        (other, want) => Err(alloc::format!(
            "canon-lower trampoline: core value {other:?} does not match declared \
             scalar kind {want:?}"
        )),
    }
}

/// Lower a [`ComponentValue`] into a core-Wasm [`Value`] per the
/// scalar arm's canonical-ABI rules. Refuses on arm mismatch.
fn component_value_to_scalar(cv: &ComponentValue, k: ScalarKind) -> Result<Value, String> {
    match (cv, k) {
        (ComponentValue::Bool(b), ScalarKind::Bool) => Ok(Value::I32(i32::from(*b))),
        (ComponentValue::S8(x), ScalarKind::S8) => Ok(Value::I32(i32::from(*x))),
        (ComponentValue::U8(x), ScalarKind::U8) => Ok(Value::I32(i32::from(*x))),
        (ComponentValue::S16(x), ScalarKind::S16) => Ok(Value::I32(i32::from(*x))),
        (ComponentValue::U16(x), ScalarKind::U16) => Ok(Value::I32(i32::from(*x))),
        (ComponentValue::S32(x), ScalarKind::S32) => Ok(Value::I32(*x)),
        #[allow(clippy::cast_possible_wrap)]
        (ComponentValue::U32(x), ScalarKind::U32) => Ok(Value::I32(*x as i32)),
        (ComponentValue::S64(x), ScalarKind::S64) => Ok(Value::I64(*x)),
        #[allow(clippy::cast_possible_wrap)]
        (ComponentValue::U64(x), ScalarKind::U64) => Ok(Value::I64(*x as i64)),
        (ComponentValue::F32(x), ScalarKind::F32) => Ok(Value::F32(*x)),
        (ComponentValue::F64(x), ScalarKind::F64) => Ok(Value::F64(*x)),
        (ComponentValue::Char(c), ScalarKind::Char) =>
        {
            #[allow(clippy::cast_possible_wrap)]
            Ok(Value::I32(*c as u32 as i32))
        }
        (other, want) => Err(alloc::format!(
            "canon-lower trampoline: dispatcher returned {other:?} but the declared \
             scalar kind is {want:?}"
        )),
    }
}

/// M15.7g: sentinel base for "synthetic imported-scope SubResource
/// preimage" values threaded via
/// [`ResourceCtx::local_to_outer_res`](crate::marshal::ResourceCtx::local_to_outer_res).
///
/// The `local_to_outer` vec [`resolve_interface_func_slot`] returns is
/// `Vec<Option<TypeIdx>>` — an outer-scope [`TypeIdx`] preimage per
/// interface-local slot. Its historical population covers only slots
/// the outer transitively aliased (via `Alias::Outer` or
/// `Alias::InstanceExport { sort: Type, ... }`); an interface's
/// `type (sub resource)` export that the outer's Rust body never
/// touches stays `None`. M15.7f patched this at the read end
/// ([`crate::marshal::resolve_resource_id_local`]) with a last-resort
/// synthesized imported-scope [`ResourceId`], but the fix masked any
/// legitimately-invalid [`TypeIdx`] the walker reached.
///
/// M15.7g tightens the write end: after the outer-alias scan,
/// [`resolve_interface_func_slot`] does one more pass and, for each
/// still-`None` `Export(Type(SubResource))` slot `s`, writes a
/// sentinel [`TypeIdx`] value `SUBRES_SYNTH_BASE + s` into
/// `local_to_outer[s]`. The read end recognises the sentinel range,
/// decodes `slot = outer.0 - SUBRES_SYNTH_BASE`, and returns
/// `ResourceId::new(u32::MAX, slot)` — byte-identical to the M15.7f
/// fallback. The fallback keeps its shape but its actionable surface
/// shrinks to "an Own/Borrow arm reached a local slot the eager scan
/// did NOT cover", which strictly indicates a scan gap rather than
/// the-shape-M15.7f-anticipated.
///
/// Sentinel range: `[SUBRES_SYNTH_BASE, u32::MAX]`. Reserves the top
/// 64K u32 values (`0xFFFF_0000 ..= u32::MAX`). A legitimate outer
/// [`TypeIdx`] can never land here in practice — `types_by_idx` is
/// bounded by the parser's `u32` slot counter, and no concrete corpus
/// approaches even 2^20 slots. The base is deliberately conservative
/// (leaves 64K room) rather than a single sentinel so per-slot
/// decoding stays a subtraction rather than a table lookup.
pub(crate) const SUBRES_SYNTH_BASE: u32 = 0xFFFF_0000;

/// Walk an interface (instance-typed) component-level import's
/// declarations and locate the func export named `func_name`. Returns
/// the 0-based `func_idx` (ordinal within the interface's *function*
/// slots) plus the func's [`wasmcm_ir::FuncType`]. Refuses on missing
/// name or non-func export.
///
/// The `func_idx` counts only exported functions, matching the
/// HostCallback's `num_funcs` contract — non-func decls (type imports,
/// type re-exports) do not consume a slot.
fn resolve_interface_func_slot(
    component: &Component,
    interface_ty_idx: TypeIdx,
    func_name: &str,
) -> Result<
    (
        u32,
        wasmcm_ir::FuncType,
        Vec<Option<TypeDef>>,
        Vec<Option<TypeIdx>>,
    ),
    RuntimeError,
> {
    let td = resolve_type_def(component, interface_ty_idx).ok_or_else(|| {
        RuntimeError::Unsupported(alloc::format!(
            "canon-lower target interface type-idx {interface_ty_idx:?} does not \
             resolve to a component-level TypeDef",
        ))
    })?;
    let TypeDef::Instance(instance_body) = td else {
        return Err(RuntimeError::Unsupported(alloc::format!(
            "canon-lower target interface type-idx {interface_ty_idx:?} is not an \
             instance-type"
        )));
    };
    let mut func_slot: u32 = 0;
    // Interface-scoped type-idx resolution: `ComponentTypeExtern::Func(TypeIdx(i))`
    // inside the export decl is *local* to the instance-type body —
    // `i` counts the type-space-introducing decls in wire order, NOT
    // into the outer component's `types_by_idx`. Wall 10b: the local
    // type space grows through THREE flavours of decl, all mixed in
    // wire order — `Type` (inline body), `Alias` whose sort is Type
    // (project a sibling instance's exported type, e.g. the wit
    // `use wasi:io/poll.{pollable}` idiom), and `Export` whose
    // extern-type is `Type(bound)` (a type-export like
    // `(export "instant" (type (eq 0)))` bumps the slot count with a
    // body that is either `Eq(k)` — same TypeDef as local[k] — or
    // `SubResource` — abstract). Pre-Wall-10b the loop only counted
    // `Type` decls; the alias- and export-slotted entries fell into
    // the interstitial indices and any func-idx that pointed at one
    // of them landed as "local type-idx out of range".
    let mut local_types: Vec<Option<TypeDef>> = Vec::new();
    // Wall 12: per-local-slot outer [`TypeIdx`] preimage. When the
    // interface's declaration is an `Alias::Outer { sort: Type, count:
    // 1, index }`, the local slot IS `outer.types_by_idx[index]` —
    // record that idx verbatim. For `Alias::Outer { count: 0, index }`
    // (project a sibling local slot), inherit its outer preimage.
    // Type-export decls (`Export { ty: Type(_) }`) initially get None;
    // the named-export scan below layers in outer preimages found via
    // `Alias::InstanceExport { sort: Type, instance: <iface>, name }`
    // slots in the outer's `types_by_idx`. Threaded into the
    // trampoline's [`marshal::ResourceCtx::local_to_outer_res`] so
    // Own / Borrow arms of the walker can resolve interface-local
    // resource Refs (in particular abstract `type (sub resource)`
    // exports whose body lives at `None`) to the outer `ResourceId`
    // via [`marshal::resolve_resource_id_local`].
    let mut local_to_outer: Vec<Option<TypeIdx>> = Vec::new();
    let mut export_names: Vec<Option<wasmcm_ir::StringId>> = Vec::new();
    // M15.7g: parallel vec marking slots that are `Export(Type(SubResource))`
    // — the concrete shape whose local body lands as `None` and whose
    // outer preimage is missing whenever the outer never aliases the
    // export. Used below to gate the sentinel-preimage layering.
    let mut is_subres_slot: Vec<bool> = Vec::new();
    for decl in &instance_body.decls {
        match decl {
            InstanceTypeDecl::Type(body) => {
                local_types.push(Some((**body).clone()));
                local_to_outer.push(None);
                export_names.push(None);
                is_subres_slot.push(false);
            }
            InstanceTypeDecl::Alias(alias) => {
                // The alias grows the type space by one slot.  When
                // the alias projects a resolvable *type*, materialise
                // the pointed-at [`TypeDef`] into the slot so
                // downstream Refs (in particular Refs *inside*
                // aggregate bodies, walked at call time by
                // [`crate::marshal::flatten_vt_local`]) chase the
                // real body rather than falling through to the
                // outer component's `types_by_idx` at the same numeric
                // index (which produces a spurious "instancetype in
                // value position" diagnostic — CM spec's local /
                // outer type spaces are entirely disjoint).
                //
                // Concretely: wit-bindgen 0.36+ emits `use pkg:iface.{r}`
                // (or the equivalent implicit `use` for a resource
                // referenced in a func-typed export) as an
                // `Alias::Outer { count: 1, sort: Type, index }` inside
                // the enclosing interface's instance-type body — count=1
                // walks one scope out (from the instance-type body to
                // the enclosing component's type space), and `index` is
                // that outer scope's `TypeIdx`. Resolve that here.
                //
                // Other alias shapes (`Alias::InstanceExport` targeting
                // a sibling instance the wit-bindgen emitter has not
                // hoisted to an Outer alias, or `Alias::Outer` at count
                // > 1 reaching through nested-component scope stacks)
                // stay as `None` for now; they only trip the diagnostic
                // when a func type transitively references them, which
                // no wasi-adjacent corpus has hit yet.
                let (resolved, outer_pre) = match alias {
                    Alias::Outer {
                        sort: wasmcm_ir::OuterSortTag::Type,
                        count: 1,
                        index,
                    } => {
                        // Route through the scope-safe helper. Fresh
                        // `visited` set — this is a top-level entry
                        // (not nested inside another projection stack).
                        // See the doc-comment on
                        // [`resolve_outer_type_for_local_scope`] for
                        // the DuckLink cross-scope-Ref surface this
                        // closes.
                        let mut visited: BTreeSet<(u32, wasmcm_ir::StringId)> =
                            BTreeSet::new();
                        (
                            resolve_outer_type_for_local_scope(
                                component,
                                TypeIdx(*index),
                                &mut visited,
                            ),
                            Some(TypeIdx(*index)),
                        )
                    }
                    Alias::Outer {
                        sort: wasmcm_ir::OuterSortTag::Type,
                        count: 0,
                        index,
                    } => (
                        local_types.get(*index as usize).and_then(Clone::clone),
                        local_to_outer.get(*index as usize).and_then(|o| *o),
                    ),
                    _ => (None, None),
                };
                local_types.push(resolved);
                local_to_outer.push(outer_pre);
                export_names.push(None);
                is_subres_slot.push(false);
            }
            InstanceTypeDecl::Export {
                name,
                ty: wasmcm_ir::ComponentTypeExtern::Type(bound),
            } => {
                match bound {
                    wasmcm_ir::TypeBound::Eq(target) => {
                        // Type export via `(type (eq K))` — resolves to the
                        // same TypeDef as local_types[K]. Clone the target
                        // slot's body (or None if the chain leads to an
                        // unresolved alias slot).
                        let inner = local_types.get(target.0 as usize).and_then(Clone::clone);
                        local_types.push(inner);
                        // Inherit the Eq target's outer preimage; the
                        // named-export scan below may layer its own
                        // preimage on top.
                        local_to_outer.push(
                            local_to_outer.get(target.0 as usize).and_then(|o| *o),
                        );
                        is_subres_slot.push(false);
                    }
                    wasmcm_ir::TypeBound::SubResource => {
                        // Abstract resource export — grows the slot count
                        // but has no callable func body.
                        local_types.push(None);
                        local_to_outer.push(None);
                        is_subres_slot.push(true);
                    }
                }
                export_names.push(Some(*name));
            }
            _ => {}
        }
    }
    // Wall 12: layer named-export outer preimages on top. Scan outer
    // `types_by_idx` for `Alias::InstanceExport { sort: Type, name }`
    // slots whose `instance` ordinal projects the same interface body
    // and whose `name` matches one of our type-export slots — the
    // outer TypeIdx of that alias slot IS the outer projection of
    // this interface's named type-export. Mirrors
    // [`project_instance_body_type_export_inlined_inner`]'s
    // named-export layering step.
    //
    // The `instance` ordinal on the alias points at the OUTER's
    // `instances_by_idx`; we need to reach that instance's declared
    // interface-type-idx and compare it against `interface_ty_idx`.
    // Match by exact `TypeIdx` equality — two Alias::InstanceExport
    // slots point at the same interface iff they resolve to the same
    // outer type-idx.
    for (outer_idx, r) in component.types_by_idx.iter().enumerate() {
        let wasmcm_ir::Origin::Alias(k) = r.origin else {
            continue;
        };
        let Some(alias) = component.aliases.get(k as usize) else {
            continue;
        };
        let (a_name, a_instance) = match alias {
            Alias::InstanceExport {
                sort: wasmcm_ir::SortTag::Type,
                instance,
                name,
            } => (*name, *instance),
            _ => continue,
        };
        // Resolve `a_instance` to its declared interface type-idx.
        let Some(inst_entry) = component.instances_by_idx.get(a_instance as usize) else {
            continue;
        };
        let import_ord = match inst_entry.origin {
            wasmcm_ir::Origin::Import(k) => k,
            _ => continue,
        };
        let Some(imp) = component.imports.get(import_ord as usize) else {
            continue;
        };
        let ExternType::Instance(ity) = imp.ty else {
            continue;
        };
        if ity != interface_ty_idx {
            continue;
        }
        for (slot, maybe_name) in export_names.iter().enumerate() {
            if maybe_name == &Some(a_name) && local_to_outer[slot].is_none() {
                #[allow(clippy::cast_possible_truncation)]
                let outer_ty = TypeIdx(outer_idx as u32);
                local_to_outer[slot] = Some(outer_ty);
            }
        }
    }
    // M15.7g: layer a synthetic imported-scope preimage on top for
    // every `Export(Type(SubResource))` slot the outer-alias scan
    // above did NOT resolve. The wac-plug shim shape from M15.7f is
    // the concrete driver: `browser:webgpu/gpu@0.8.0` declares ~24
    // resource exports; the shim's Rust body only aliases the ones it
    // directly touches. Unaliased slots (e.g. `command-buffer`) would
    // otherwise fall all the way to [`crate::marshal::resolve_resource_id_local`]'s
    // last-resort pass-through fallback — this pass moves the write-
    // end scan flush with the read-end shape, so the fallback shrinks
    // to indicating a scan gap we did not anticipate.
    //
    // Encoding: `local_to_outer[s] = Some(TypeIdx(SUBRES_SYNTH_BASE + s))`.
    // The reader ([`crate::marshal::resolve_resource_id_local`]) sees
    // the sentinel range and decodes to `ResourceId::new(u32::MAX, s)`
    // — byte-identical to the pre-M15.7g fallback for the same slot.
    for (slot, is_subres) in is_subres_slot.iter().enumerate() {
        if *is_subres && local_to_outer[slot].is_none() {
            #[allow(clippy::cast_possible_truncation)]
            let sentinel = TypeIdx(SUBRES_SYNTH_BASE.saturating_add(slot as u32));
            local_to_outer[slot] = Some(sentinel);
        }
    }
    for decl in &instance_body.decls {
        if let InstanceTypeDecl::Export { name, ty } = decl {
            let wasmcm_ir::ComponentTypeExtern::Func(fnty_idx) = ty else {
                // Non-func export — does not consume a func slot.
                continue;
            };
            let decl_name = component.strings.get(*name).unwrap_or("");
            if decl_name == func_name {
                let td_opt = local_types.get(fnty_idx.0 as usize).ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "canon-lower target func '{func_name}' in interface \
                         {interface_ty_idx:?}: local type-idx {fnty_idx:?} out of \
                         range (interface has {n} local types)",
                        n = local_types.len(),
                    ))
                })?;
                let td = td_opt.as_ref().ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "canon-lower target func '{func_name}' in interface \
                         {interface_ty_idx:?}: local type-idx {fnty_idx:?} resolves to a \
                         type-space slot whose body is not materialised here (aliased or \
                         abstract-resource); a func type cannot itself be an alias slot"
                    ))
                })?;
                let ty = match td {
                    TypeDef::Func(f) => f.clone(),
                    _ => {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "canon-lower target func '{func_name}' in interface \
                         {interface_ty_idx:?}: local type-idx {fnty_idx:?} is not a \
                         func type"
                        )))
                    }
                };
                // Wall 10b follow-through: the func type's `Ref(TypeIdx(_))`
                // arms point into the interface's *local* type space,
                // not the enclosing component's `types_by_idx`. Chase
                // each Ref through `local_types` to a leaf primitive so
                // the returned FuncType is self-contained and safe to
                // feed into the outer-component scalar-only bridge
                // (which resolves Refs against `types_by_idx`).
                let inlined = inline_local_type_refs(&ty, &local_types)?;
                return Ok((func_slot, inlined, local_types, local_to_outer));
            }
            func_slot = func_slot.saturating_add(1);
        }
    }
    Err(RuntimeError::Unsupported(alloc::format!(
        "canon-lower target interface {interface_ty_idx:?} does not export a func \
         named '{func_name}'"
    )))
}

/// Wall 11 (provider-side ordering translation): extract the list of
/// func-typed export names from an interface-type body, in wire order.
///
/// Used by [`Runtime::instantiate_with_ref_imports`] at the top-level
/// entry to snapshot the FULL provider's declared function ordering
/// for each [`RefImportSource::HostCallback`]-satisfied import. That
/// snapshot flows through [`clone_ref_import_source`] into every
/// nested-component sub-imports map so a nested canon-lower can
/// translate its subset-local `func_idx_in_interface` to the FULL
/// provider's dispatch index by looking up the canon-lower's
/// `projected_name` in the returned list.
///
/// The wac composition pattern is: the top-level component imports
/// `wasip2:host/primitives` with the full 19-func interface type; a
/// nested sub-component imports the SAME interface with a subset type
/// carrying only the funcs that sub-component actually uses (e.g.
/// `wasi:random/random`'s shim declares a
/// `wasip2:host/primitives` import with just `random-get-bytes`). The
/// nested's `resolve_interface_func_slot` returns `func_slot=0` for
/// `random-get-bytes` (subset-local), but the JS-side host provider
/// (registered against the FULL 19-func interface) expects `func_idx=11`
/// for that name. Without translation, the dispatch lands on the
/// wrong JS-side switch arm — surfacing as a canonical type mismatch
/// at store time (e.g. `expected list, got result` when
/// `random-get-bytes` mistakenly routes to `stream-stdin-read`).
///
/// The returned vec is ordered exactly as the FULL provider expects —
/// the host-side registration MUST use the interface's declared wire
/// order (as `wasip2:host/primitives` does in
/// `web/src/adopt/hosts.js`).
///
/// Returns an empty vec if the interface type is not an
/// [`TypeDef::Instance`] body or the ordinal is out of range — the
/// caller treats an empty vec as "translation disabled" and passes the
/// local `func_slot` through unchanged (preserving the pre-Wall-11
/// dispatch wire for non-Instance-typed HostCallback imports).
fn extract_iface_func_names(
    component: &Component,
    iface_ty_idx: TypeIdx,
) -> Vec<String> {
    let Some(td) = resolve_type_def(component, iface_ty_idx) else {
        return Vec::new();
    };
    let TypeDef::Instance(instance_body) = td else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for decl in &instance_body.decls {
        if let InstanceTypeDecl::Export { name, ty } = decl {
            let wasmcm_ir::ComponentTypeExtern::Func(_) = ty else {
                continue;
            };
            let decl_name = component.strings.get(*name).unwrap_or("");
            out.push(decl_name.into());
        }
    }
    out
}

/// Wall 10b helper: rewrite every `ValType::Ref(TypeIdx(N))` in a
/// FuncType so it points at the underlying primitive (or, when the
/// chain resolves to another Ref, at the ultimate leaf), using the
/// interface's own local type-space instead of the outer component's.
///
/// `resolve_interface_func_slot` returns a `FuncType` whose Refs are
/// local — indices into the interface's type space. The downstream
/// scalar-only bridge in `mint_host_callback_handle` resolves Refs
/// against the enclosing component's `types_by_idx`, which is a
/// different space and would either miss the entry or land on a wholly
/// unrelated body. Inlining the local body up front avoids that
/// mismatch — the returned FuncType carries only `Prim(_)` leaves for
/// the arms we support.
fn inline_local_type_refs(
    ty: &wasmcm_ir::FuncType,
    local_types: &[Option<TypeDef>],
) -> Result<wasmcm_ir::FuncType, RuntimeError> {
    let mut params: alloc::vec::Vec<(wasmcm_ir::StringId, ValType)> =
        alloc::vec::Vec::with_capacity(ty.params.len());
    for (name, vt) in &ty.params {
        params.push((*name, inline_local_val_ref(vt, local_types)?));
    }
    let result = match &ty.result {
        None => None,
        Some(vt) => Some(inline_local_val_ref(vt, local_types)?),
    };
    Ok(wasmcm_ir::FuncType {
        params: params.into_boxed_slice(),
        result,
        is_async: ty.is_async,
    })
}

/// Inline one `ValType`. Chases Refs through the interface's local
/// type space up to a `Defined(Prim(_))` leaf; leaves aggregate Refs
/// as-is (holdout-3: those get resolved against the LOCAL type space
/// at trampoline call time via the `local_types` capture on
/// [`Runtime::mint_host_callback_handle`]).
///
/// - Prim: pass through.
/// - Ref to `Prim(_)`: inline to the Prim (scalar fast path).
/// - Ref to any other `Defined(_)`: preserve the Ref unchanged. The
///   downstream trampoline captures the interface's local type space
///   and consults it first when resolving these Refs at call time.
/// - Ref to an unresolved / aliased / abstract slot: refuse with the
///   same diagnostic as before.
fn inline_local_val_ref(
    vt: &ValType,
    local_types: &[Option<TypeDef>],
) -> Result<ValType, RuntimeError> {
    match vt {
        ValType::Prim(p) => Ok(ValType::Prim(*p)),
        ValType::Ref(idx) => {
            let td_opt = local_types.get(idx.0 as usize).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "canon-lower interface func's Ref({idx:?}) is outside the \
                     interface's local type space (has {n} local types)",
                    n = local_types.len(),
                ))
            })?;
            let td = td_opt.as_ref().ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "canon-lower interface func's Ref({idx:?}) points at a local \
                     type-space slot with no materialised body (aliased or \
                     abstract-resource)"
                ))
            })?;
            match td {
                TypeDef::Defined(DefValType::Prim(p)) => Ok(ValType::Prim(*p)),
                // Holdout-3: aggregate / handle Refs stay as Refs;
                // the trampoline resolves them at call time against
                // the captured local type space.
                TypeDef::Defined(_) => Ok(ValType::Ref(*idx)),
                other => Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower interface func's Ref({idx:?}) inlines to {other:?} \
                     — only Prim leaves and defined aggregate bodies flow through"
                ))),
            }
        }
    }
}

/// A caller-supplied satisfying source for one of a component's
/// declared component-level imports (M7 + Wall 2 of the full-sandwich
/// walls).
///
/// Two flavours:
///
/// - [`Self::Instance`] — the M7 classic. The import is satisfied
///   from an already-instantiated source [`RuntimeInstance`] whose
///   exports match the declared import by name. The mutable borrow is
///   held only for the duration of
///   [`Runtime::instantiate_with_imports`] — validation reads the
///   source's exports table; the resulting [`RuntimeInstance`] does
///   not retain the borrow.
/// - [`Self::HostCallback`] — Wall 2 of the full-sandwich walls. The
///   import is satisfied from a host-supplied dispatcher closure that
///   the runtime can invoke to fulfil calls into the imported
///   interface. Introduced for the Endive sandwich, where the
///   satisfier lives on the JVM side and cannot be represented as a
///   [`RuntimeInstance`]. See [`HostCallbackDispatch`] for the
///   per-call contract.
///
/// ## Wall 2 dispatch ceiling
///
/// A [`Self::HostCallback`] slot is validated at bind time (its
/// declared `num_funcs` and interface name become part of
/// [`RuntimeInstance::satisfied_import_names`] / the stored dispatcher
/// table). The runtime's canon-lower ⇒ core-func chain that would
/// eventually invoke the closure is still deferred alongside the
/// core-instance-instantiate-args gap in `CoreInstance::Instantiate`
/// — a component that reaches for it lands as
/// [`RuntimeError::Unsupported`] with the same diagnostic as before.
/// The wall exists so the ABI + wiring is in place; the deferred
/// runtime pieces close on their own schedule.
pub enum ImportedInstance<'a> {
    /// M7 classic: satisfy the import from an already-instantiated
    /// source [`RuntimeInstance`].
    Instance {
        /// The already-instantiated source component. Its exports
        /// satisfy the outer component's imports by name.
        instance: &'a mut RuntimeInstance,
    },
    /// Wall 2: satisfy the import from a host-supplied dispatcher.
    ///
    /// The runtime records the tuple and the eventual call path
    /// (canon-lower ⇒ core import ⇒ callback wire) reaches for the
    /// stored dispatcher by name. See the type-level doc-comment for
    /// the milestone ceiling.
    HostCallback {
        /// Opaque provider id echoed back through
        /// [`RuntimeInstance::satisfied_import_provider_id`] so hosts
        /// that own the id-space (e.g. the wasmcm-runtime-guest side
        /// that assigns per-provider handles) can trace a satisfied
        /// import back to their registration.
        provider_id: HostProviderId,
        /// Number of function slots the provider advertises. Wall 2
        /// dispatch (once wired) bounds-checks any func-idx it hands
        /// through the wire against this value.
        num_funcs: u32,
        /// The dispatcher itself. See [`HostCallbackDispatch`] for the
        /// per-call contract.
        dispatch: HostCallbackDispatch,
        /// Optional memory-mode context — required by canon-lower
        /// signatures that transitively contain `string` / `list<T>`
        /// (holdout-3 memory-mode follow-up). See
        /// [`HostCallbackMemory`] for what the trampoline needs; when
        /// absent, memory-mode signatures still refuse at synthesis
        /// time with a diagnostic that names the offending leaf.
        memory: Option<HostCallbackMemory>,
    },
}

/// Late-bound memory + realloc handles a
/// [`ImportedInstance::HostCallback`] can supply to unlock memory-mode
/// aggregate signatures for its canon-lower trampoline. Introduced by
/// holdout-3's memory-mode follow-up.
///
/// The caller (whichever host owns the import satisfier) is
/// responsible for constructing these against whatever memory /
/// allocator it wants the trampoline to lift / lower against.  In the
/// typical wasmos host shape, the caller has already stood up an
/// engine and stashed a memory + realloc handle inside it; the
/// widened [`wasmcm_host_api::HostFuncCallbackExt`] surface hands the
/// trampoline `&dyn HostEngine` at dispatch time so the closure can
/// read / write against `memory` and drive `realloc` through the
/// engine itself — no separate engine handle is threaded here.
///
/// Purely optional: a `HostCallback` slot that satisfies a scalar-
/// only or memory-free-aggregate interface can leave the `memory`
/// field on the outer variant set to `None`; the trampoline never
/// reaches for `memory` / `realloc` in that case.
#[derive(Clone, Copy, Debug)]
pub struct HostCallbackMemory {
    /// Memory handle the trampoline reads args from / writes
    /// results into. In the typical shape, this is the memory the
    /// GUEST exports (`(memory)` canon opt) — the trampoline is
    /// invoked from inside `engine.call` on a guest core function,
    /// and the args on the flat wire encode `(ptr, len)` pairs into
    /// that memory.
    pub memory: wasmcm_host_api::MemoryHandle,
    /// `cabi_realloc` (or an equivalent allocator wrapper) the
    /// trampoline invokes to obtain destination pointers when
    /// lowering a memory-mode result back onto the wire.
    pub realloc: wasmcm_host_api::FuncHandle,
    /// String encoding the trampoline uses for `string` leaves —
    /// mirrors the `string-encoding` canon opt on the interface.
    pub string_encoding: StringEncoding,
}

/// Wall 7 (lift-to-lower adapter): OUTER canon-lift's memory +
/// realloc + string-encoding capture for the LIFT-side marshalling
/// hop of the adapter body.
///
/// Two directions of memory access on the OUTER side:
///  - READ (results-spill): the shim's raw handle returns a retptr
///    into OUTER memory; the adapter body walks the canonical-ABI
///    layout at that offset using `memory` + `string_encoding`.
///  - WRITE (memory-mode params): each memory-mode param needs a
///    fresh allocation in OUTER memory (string bytes / list
///    elements) — the adapter body drives `realloc` via
///    [`marshal::lower_flat_component_value_memfull`] to reserve
///    space and copy the guest-side payload in.
///
/// `has_realloc` mirrors whether the write path is live: when
/// `false`, `realloc` is a zero-handle sentinel and the trampoline
/// body must never call through it. Kept explicit rather than
/// modelled as `Option<FuncHandle>` because the memfull lower walker
/// always takes a `FuncHandle` and refusing at synth-time (instead of
/// mid-call) is the cleaner failure mode.
#[derive(Clone, Copy, Debug)]
struct OuterCtx {
    memory: wasmcm_host_api::MemoryHandle,
    realloc: wasmcm_host_api::FuncHandle,
    string_encoding: StringEncoding,
    #[allow(dead_code)]
    has_realloc: bool,
}

/// Opaque provider id used to correlate a [`ImportedInstance::HostCallback`]
/// back to the registration on the host side (Wall 1 guest-side table
/// + Wall 3 Java-side dispatcher registry).
///
/// The runtime never introspects the id — it stores it verbatim and
/// hands it back through [`RuntimeInstance::satisfied_import_provider_id`]
/// for diagnostic / cross-check use. The zero value is not treated
/// specially by the runtime; callers that want a "null" sentinel
/// should reserve it themselves.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(transparent)]
pub struct HostProviderId(pub u32);

/// Dispatcher closure for a [`ImportedInstance::HostCallback`]-backed
/// import (Wall 2).
///
/// Given a `func_idx` (0-based position within the interface's
/// function slots — validated against `num_funcs` at bind time when
/// the runtime eventually wires the canon-lower ⇒ callback path) and
/// the args as [`ComponentValue`]s, the closure produces the results
/// or a [`RuntimeError`]. The runtime never introspects the closure's
/// shape — it only invokes it, so a Java-side FFI trampoline / a
/// Rust-native impl / a mock spy all satisfy it identically.
///
/// `Send + Sync` because a runtime may in principle be shared across
/// threads on non-wasm targets. Guest builds on
/// wasm32-unknown-unknown are single-threaded but pay no penalty for
/// the bound.
pub type HostCallbackDispatch = alloc::sync::Arc<
    dyn Fn(u32, &[ComponentValue]) -> Result<Vec<ComponentValue>, RuntimeError> + Send + Sync,
>;

/// Internal shared shape of the two [`ImportedInstance`] variants,
/// used by [`Runtime::instantiate_with_ref_imports`] so the recursive
/// nested-component loop (which only ever produces `Instance` entries)
/// and the public entry (which may produce either) share one code
/// path.
enum RefImportSource<'a> {
    Instance(&'a RuntimeInstance),
    HostCallback {
        provider_id: HostProviderId,
        num_funcs: u32,
        dispatch: HostCallbackDispatch,
        /// Optional memory-mode context (holdout-3 memory-mode
        /// follow-up). See [`HostCallbackMemory`] for the fields.
        memory: Option<HostCallbackMemory>,
        /// Wall 11 (provider-side ordering translation): the FULL
        /// provider's declared function-name list in wire order,
        /// captured at the top-level instantiate boundary from the
        /// outer component's declared import interface-type body.
        ///
        /// A nested-component canon-lower whose target interface is a
        /// SUBSET of this provider (wac wires each sub-component with
        /// only the funcs it actually uses) computes its own local
        /// `func_slot` from the subset body's Func-export ordering —
        /// which does not agree with the FULL provider's ordering. The
        /// [`Runtime::synthesize_canon_lower_func`] site consults
        /// this list to translate the subset's `projected_name` back
        /// to the FULL provider's dispatch index before wiring the
        /// trampoline (see [`extract_iface_func_names`] for the
        /// snapshotting site).
        ///
        /// Empty when the source is not backed by a wire-declared
        /// instance-typed interface (Wall 5 stub, func-typed imports,
        /// pre-Wall-11 fixtures that never re-import) — the
        /// canon-lower synth path treats an empty list as "no
        /// translation available" and passes the subset-local slot
        /// through unchanged (preserving the pre-Wall-11 wire on the
        /// no-subset code path).
        provider_func_names: alloc::sync::Arc<Vec<String>>,
    },
    /// Wall 6: satisfy a type-typed import from a `TypeIdx` in the
    /// enclosing (outer) component's type space. Produced only by
    /// [`resolve_component_arg_source`] when a nested-component
    /// `Instantiate` arg targets `SortIdx::Type(_)` (wit-bindgen 0.36
    /// shim-component pattern: `(with "import-type-pollable" (type
    /// $pollable))`). The runtime does not introspect the type — the
    /// caller-supplied ordinal is checked to be in-bounds and the
    /// nested component's declared import must itself be
    /// [`ExternType::Type`]; a full subtype check against the declared
    /// bound is out of scope for this wall.
    ///
    /// `type_idx` is an ordinal in the *producer's* (outer) type
    /// space — NOT the nested consumer's. `enclosing_type_space_len`
    /// carries `outer.types_by_idx.len()` so
    /// [`Runtime::validate_ref_imports`] can bounds-check against the
    /// correct space (the nested component's `types_by_idx` is
    /// unrelated and would spuriously reject valid outer ordinals —
    /// see the multi-shim wac composition that surfaces
    /// `import-type-input-stream`).
    Type {
        type_idx: TypeIdx,
        enclosing_type_space_len: usize,
    },
    /// Wall 11: satisfy a func-typed import from a concrete callable
    /// [`FuncHandle`]. Produced by
    /// [`resolve_component_arg_source`] when the outer's
    /// `(with "import-func-<name>" (func $canon-lifted))`
    /// arg targets a canon-lifted outer func — the wit-bindgen 0.36
    /// shim-component pattern where the shim's `import-func-<name>`
    /// import is satisfied by the outer's own canon-lift on a core
    /// func. The retained `func_ty` is the component-level signature
    /// (with `ValType` params/results) so a downstream binder can
    /// shape-check without re-walking the outer's canon table.
    ///
    /// Wall 11 (call_export routing): `canon_opts` carries the outer
    /// canon-lift's resolved memory/realloc/string-encoding tuple so a
    /// shim that re-exports this handle can drive the full
    /// canonical-ABI lower/call/lift pipeline (`call_export_core`) —
    /// not just hand the raw handle to a `synthesize_canon_lower_func`
    /// consumer. Populated when the outer's canon-lift opts resolve
    /// successfully; falls back to `None` for the M4 Wall-5 fixture
    /// shape whose canon-lift's core func doesn't materialise, in
    /// which case only the sandwich (`imported_func_handle`) path
    /// stays open and the `call_export` route surfaces the pre-Wall-11
    /// Unsupported diagnostic.
    Func {
        /// Direct callable handle for the underlying core func.
        handle: FuncHandle,
        /// Component-level signature declared by the canon-lift.
        func_ty: FuncType,
        /// Resolved canon opts from the outer's canon-lift, when
        /// available. Threads memory + realloc + string-encoding into
        /// the shim's `try_bind_imported_func_export` so the resulting
        /// [`LocalBinding`] speaks the same marshalling wire the outer
        /// declared.
        canon_opts: Option<ResolvedCanonOpts>,
        /// Stage-1 diagnostic uplift: when `canon_opts` is `None`,
        /// carries the swallowed `resolve_canon_opts` error message so
        /// the pre-Wall-11 diagnostic emitted at `call_export` time
        /// can surface WHY resolution failed instead of only that it
        /// did. Cloned per satisfaction; typically empty because most
        /// canon-lifts resolve.
        canon_opts_err: Option<alloc::string::String>,
    },
}

/// One row of the "which imports were satisfied at instantiate time"
/// diary kept on [`RuntimeInstance`]. Currently exposed only to the
/// crate; a future cross-component call path will read the func_ty
/// off it to route args through the correct lift/lower composition.
#[derive(Clone)]
pub(crate) struct ImportSatisfaction {
    /// Wire name of the satisfied import.
    #[allow(dead_code)]
    pub name: String,
    /// The declared extern-type of the import, captured verbatim so a
    /// later cross-component call path can walk it without going back
    /// through the source component.
    #[allow(dead_code)]
    pub ty: ExternType,
    /// Wall 2: which flavour of [`ImportedInstance`] satisfied the
    /// import — the [`RuntimeInstance`]-backed classic form or a
    /// host callback. Delegate-binding + cross-component invocation
    /// consult this to route calls the right way; the sandwich test
    /// asserts on it to prove the callback path actually took hold.
    pub source: ImportSource,
}

/// The satisfying-source tag on an [`ImportSatisfaction`] diary row.
/// The `Instance` arm carries no payload (the source instance is not
/// kept alive past `instantiate_with_imports`); the `HostCallback`
/// arm keeps its dispatcher live for the lifetime of the built
/// [`RuntimeInstance`] so a later canon-lower ⇒ callback dispatch
/// can reach it.
#[derive(Clone)]
pub(crate) enum ImportSource {
    /// Satisfied from another already-instantiated component.
    #[allow(dead_code)]
    Instance,
    /// Satisfied from a host-supplied callback dispatcher (Wall 2).
    #[allow(dead_code)]
    HostCallback {
        provider_id: HostProviderId,
        num_funcs: u32,
        dispatch: HostCallbackDispatch,
        /// Optional memory-mode context (holdout-3 memory-mode
        /// follow-up).
        memory: Option<HostCallbackMemory>,
    },
    /// Wall 7a: satisfied from a component-level type ordinal passed
    /// as a nested-component `Instantiate` arg. The stored `TypeIdx`
    /// points into the enclosing (outer) component's type space and
    /// is retained for diagnostic / future subtype-check use — the
    /// dispatch surface never touches a type-typed import.
    #[allow(dead_code)]
    Type(TypeIdx),
    /// Wall 11: satisfied from a concrete callable [`FuncHandle`]
    /// produced by resolving the outer's canon-lift-arg. Retained on
    /// the diary so an introspection call can spot func-typed imports
    /// whose satisfier is a direct handle rather than a callback.
    #[allow(dead_code)]
    Func(FuncHandle),
}

impl core::fmt::Debug for ImportSatisfaction {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ImportSatisfaction")
            .field("name", &self.name)
            .field("ty", &self.ty)
            .field(
                "source",
                &match &self.source {
                    ImportSource::Instance => "Instance",
                    ImportSource::HostCallback { .. } => "HostCallback",
                    ImportSource::Type(_) => "Type",
                    ImportSource::Func(_) => "Func",
                },
            )
            .finish()
    }
}

/// Resolved canon-opt bag stored on each [`ExportBinding`].
///
/// Populated once at bind time so `call_export` does not have to
/// re-walk the alias chain for every invocation.
#[derive(Copy, Clone, Debug)]
struct ResolvedCanonOpts {
    memory: Option<MemoryHandle>,
    realloc: Option<FuncHandle>,
    post_return: Option<FuncHandle>,
    string_encoding: StringEncoding,
    /// M12e-beta.2: resolved `opts.callback` handle. `Some` when the
    /// canon lift/lower declared `opts.callback = Some(F)`; the host
    /// invokes it via [`RuntimeInstance::invoke_lift_callback`] on
    /// task completion. Bind-time resolution ensures a bad callback
    /// index surfaces here rather than at first invocation.
    callback: Option<FuncHandle>,
    /// M12c call-export follow-up: `true` when the lift declared
    /// `opts.async_ = true` OR `opts.always_task_return = true` — the
    /// two shapes that produce a single packed-i32 return convention
    /// per Canon.md §Async lift instead of the standard scalar /
    /// aggregate / memory-mode flat return. `call_export_core`
    /// branches on this bit into [`RuntimeInstance::call_export_async_core`]
    /// which drives the callback state machine until `task.return`
    /// captures the payload in `AsyncTaskTable`. See
    /// `docs/m12c-call-export-async-lift.md`.
    async_lift: bool,
}

/// Return the `TypeIdx` if `export.ascribed` is a `Func(TypeIdx)`.
/// A missing or non-func ascription returns `None`.
fn export_ascribed_func_type(export: &wasmcm_ir::Export) -> Option<TypeIdx> {
    match export.ascribed.as_ref()? {
        ExternType::Func(idx) => Some(*idx),
        _ => None,
    }
}

/// Wall 11 (call_export routing) helper: return the shim's own
/// component-local [`FuncType`] for an export whose `ascribed` field
/// names a [`TypeIdx`] resolvable to a `TypeDef::Func` in the shim's
/// type space. Used by [`Runtime::try_bind_imported_func_export`] so
/// the [`LocalBinding`] view stored on the shim carries a func_ty
/// whose `ValType::Ref(TypeIdx)` payloads resolve against the shim's
/// own `types_by_idx` — not the outer's, which would trip the
/// marshaller on cross-component type-index mis-resolution.
fn shim_ascribed_func_type<'a>(
    component: &'a Component,
    export: &wasmcm_ir::Export,
) -> Option<&'a FuncType> {
    let idx = export_ascribed_func_type(export)?;
    match resolve_type_def(component, idx)? {
        TypeDef::Func(f) => Some(f),
        _ => None,
    }
}

/// Would this func's params or results have to go through the memory
/// path? Any type that returns a non-empty flat sequence containing
/// something that isn't natively representable as flat args (or that
/// itself contains a string / list / aggregate needing memory) causes
/// this to be `true`.
///
/// The concrete rule we check: if any param's or result's type is a
/// string or list, we need memory. Records/tuples of pure scalars
/// (like `06-record`'s point) do not — their fields ride flat until
/// the join limit is hit. But when the *combined* flat length exceeds
/// [`wasmcm_canonical::MAX_FLAT_PARAMS`] / [`MAX_FLAT_RESULTS`], the
/// spill-into-memory convention kicks in and we'll need both memory
/// and realloc for storing the tuple / loading the tuple.
fn func_signature_needs_memory(component: &Component, ty: &FuncType) -> Result<bool, RuntimeError> {
    for (_, vt) in &ty.params {
        if type_needs_memory(component, vt)? {
            return Ok(true);
        }
    }
    if let Some(vt) = &ty.result {
        if type_needs_memory(component, vt)? {
            return Ok(true);
        }
    }
    // Overall flat-length spill check.
    let mut params_flat: Vec<wasmcm_canonical::CoreFlatType> = Vec::new();
    for (_, vt) in &ty.params {
        params_flat.append(&mut marshal::flatten_vt(component, vt)?);
    }
    if params_flat.len() > wasmcm_canonical::MAX_FLAT_PARAMS {
        return Ok(true);
    }
    if let Some(vt) = &ty.result {
        let result_flat = marshal::flatten_vt(component, vt)?;
        if result_flat.len() > MAX_FLAT_RESULTS {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Does a canon-lift's parameter list require host-side allocation
/// into guest memory (i.e., does the runtime need `realloc` to
/// build the params tuple)?
///
/// The distinction matters because the canonical ABI splits
/// allocation duty between caller and callee:
///
/// - **Host-allocates for a param:** if a param is (transitively) a
///   `string` / `list<T>` / `error-context`, or the flat-params tuple
///   exceeds [`wasmcm_canonical::MAX_FLAT_PARAMS`], the host writes
///   the params tuple into guest memory via `realloc` and passes a
///   pointer. Realloc is required.
/// - **Guest-allocates for a result:** if a result is (transitively)
///   a `string` / `list<T>`, the guest allocates the return buffer in
///   its own memory and hands the host a pointer to read from —
///   `post-return` releases it. The host never allocates for results,
///   so realloc is NOT required.
///
/// This asymmetry is why wit-bindgen emits `(memory M)
/// string-encoding=E (post-return N)` — with no `(realloc R)` — for
/// read-only lifts like `() -> string`: no host-side allocation is
/// ever on the path.
fn func_params_need_realloc(component: &Component, ty: &FuncType) -> Result<bool, RuntimeError> {
    for (_, vt) in &ty.params {
        if type_needs_memory(component, vt)? {
            return Ok(true);
        }
    }
    // Flat-params spill: exceeds MAX_FLAT_PARAMS => canonical-ABI
    // routes the tuple through linear memory (indirect params). The
    // host writes that tuple via realloc.
    let mut params_flat: Vec<wasmcm_canonical::CoreFlatType> = Vec::new();
    for (_, vt) in &ty.params {
        params_flat.append(&mut marshal::flatten_vt(component, vt)?);
    }
    if params_flat.len() > wasmcm_canonical::MAX_FLAT_PARAMS {
        return Ok(true);
    }
    Ok(false)
}

/// Hard cap on cycle-guarded type-walker recursion depth. Matches
/// [`crate::marshal::FLATTEN_RECURSION_DEPTH_CAP`]. Real corpora don't
/// stack aggregate types this deep; hitting it means the visited-set
/// probably missed a projection cycle (e.g. an outer TypeIdx
/// substitution that landed on a structurally-different-but-recursive
/// slot). Surfaces as `RuntimeError::Unsupported`.
const TYPE_WALK_RECURSION_DEPTH_CAP: usize = 512;

fn type_walk_recursion_error(idx: TypeIdx) -> RuntimeError {
    RuntimeError::Unsupported(alloc::format!(
        "recursive value type at TypeIdx({}) — synthesis-time walker \
         re-entered the same type on a single resolution chain; \
         cross-scope Ref rewriting may have looped through an \
         `Alias::InstanceExport` projection",
        idx.0
    ))
}

fn type_walk_depth_error() -> RuntimeError {
    RuntimeError::Unsupported(alloc::format!(
        "value type walker recursion depth exceeded {} — refusing to \
         blow the guest stack; the type graph is too deep or a \
         projection cycle escaped the visited-set",
        TYPE_WALK_RECURSION_DEPTH_CAP
    ))
}

/// Scope discriminator paired with a `TypeIdx` value inside the
/// [`type_needs_memory_guarded`] visited set. Mirrors
/// [`crate::marshal::RefScope`] and lands for the same reason:
/// interface-local Refs projected in through an
/// `Alias::InstanceExport` chain live in a different index space
/// from the outer component's `types_by_idx`, so a naïve
/// `BTreeSet<u32>` would false-positive when an aliased type's slot
/// N and the outer's slot N both appear on the walk stack — a
/// completely legal shape emitted by any `cargo component build`
/// that lowers a world-level `use <iface>.{<types>...}` clause (or,
/// via an interface-export shape, references a type through the
/// enclosing types instance).
///
/// Threading a scope tag alongside the index keeps the guard precise
/// while still catching every real cycle. Companion to the marshal-
/// side fix at [`crate::marshal::RefVisited`] which the tesseract-
/// browser regression test at `tests/tesseract_recursion_repro.rs`
/// pins; this walker landed after that fix and inherited the same
/// scope-collision bug on the synthesis-time
/// [`resolve_canon_opts`] path.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum TypeWalkScope {
    /// The `TypeIdx` was resolved via the outer component's
    /// `types_by_idx` (the `resolve_type_def` fast path).
    Outer,
    /// The `TypeIdx` was resolved via [`resolve_type_def_through_aliases`]
    /// (an `Alias::Outer` / `Alias::InstanceExport` chase). Field Refs
    /// inside the returned owned `TypeDef` are numerically valid in the
    /// source-scope but numerically overlap with the outer's `Outer`
    /// entries — track them as `Aliased` so the cycle guard doesn't
    /// conflate the two.
    Aliased,
}

/// Recursive: does this type shape ever need memory (via a string /
/// list) even when it rides flat?
///
/// **Cycle-guarded.** See [`type_walk_recursion_error`] for the
/// mechanism — the pre-fix walker matched the marshal-side flatten
/// bug where a cross-scope InstanceExport projection substituted an
/// outer Ref that looped through this walker on synthesis-time
/// `resolve_canon_opts`, blowing the guest wasm stack with a
/// `RangeError` instead of surfacing a diagnosable error.
fn type_needs_memory(component: &Component, vt: &ValType) -> Result<bool, RuntimeError> {
    let mut visited: alloc::collections::BTreeSet<(TypeWalkScope, u32)> =
        alloc::collections::BTreeSet::new();
    type_needs_memory_guarded(component, vt, TypeWalkScope::Outer, 0, &mut visited)
}

fn type_needs_memory_guarded(
    component: &Component,
    vt: &ValType,
    scope: TypeWalkScope,
    depth: usize,
    visited: &mut alloc::collections::BTreeSet<(TypeWalkScope, u32)>,
) -> Result<bool, RuntimeError> {
    // Depth cap spans scope crossings (unlike `visited.len()` which is
    // scope-local) — real deep-but-non-cyclic type graphs still get
    // caught before the guest wasm stack overflows.
    if depth > TYPE_WALK_RECURSION_DEPTH_CAP {
        return Err(type_walk_depth_error());
    }
    match vt {
        ValType::Prim(PrimValType::String | PrimValType::ErrorContext) => Ok(true),
        ValType::Prim(_) => Ok(false),
        ValType::Ref(idx) => {
            let key = (scope, idx.0);
            if !visited.insert(key) {
                return Err(type_walk_recursion_error(*idx));
            }
            let out = type_needs_memory_ref(component, *idx, scope, depth + 1, visited);
            visited.remove(&key);
            out
        }
    }
}

fn type_needs_memory_ref(
    component: &Component,
    idx: TypeIdx,
    caller_scope: TypeWalkScope,
    depth: usize,
    visited: &mut alloc::collections::BTreeSet<(TypeWalkScope, u32)>,
) -> Result<bool, RuntimeError> {
    // Route the typeidx through `types_by_idx` — an aggregate
    // that lives in a re-projected component-level export slot
    // has no direct entry in the producer-keyed `component.types`
    // vector. Same rationale as `resolve_type_def`.
    //
    // Wall 8: when the direct Origin::Definition lookup misses,
    // chase through `resolve_type_def_through_aliases` which
    // walks BOTH `Alias::Outer { sort: Type, count: 0, index }`
    // chains AND `Alias::InstanceExport { sort: Type, instance,
    // name }` chains (via
    // `project_instance_body_type_export`). Wit-bindgen's
    // WAC-composed shim shape mints alias-only type slots
    // (both flavours) for signatures that transitively `use
    // pkg:iface.{some-type}` at the enclosing component scope;
    // the bind-time canon-opts check (via `resolve_canon_opts`
    // → `func_signature_needs_memory`) needs to see through
    // those aliases without changing Origin::Definition
    // semantics for direct-definition slots. The alias-chased
    // path returns an owned `TypeDef` (the projection helper
    // may inline instance-body Refs), so we bind it locally
    // and match on the borrow.
    let owned_td: Option<TypeDef> = if resolve_type_def(component, idx).is_none() {
        resolve_type_def_through_aliases(component, idx)
    } else {
        None
    };
    let td_ref: &TypeDef = if let Some(ref o) = owned_td {
        o
    } else {
        resolve_type_def(component, idx).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "value type references type index {} which is outside the type space",
                idx.0
            ))
        })?
    };
    // Descent scope: if we went through an alias chase to resolve `idx`,
    // the owned `TypeDef`'s field Refs point into the source (interface-
    // local / instance-local) scope, which numerically overlaps the outer
    // component's `types_by_idx`. A single coarse `Aliased` bucket in the
    // visited set is not enough: within a single alias-chased descent the
    // owned `TypeDef` can legitimately reference the SAME TypeIdx more
    // than once across sibling branches (e.g. `record message { source:
    // actor-ref, destination: actor-name, ... }` where `actor-ref` and
    // `actor-name` both project through the same `girder:actor/types`
    // instance and land on overlapping numeric slots) — the caller-scope
    // visited entries would then false-positive against those legitimate
    // sibling revisits.
    //
    // Fix: hand alias-chased descents a FRESH visited set, isolated from
    // whatever the outer walk already had on its stack. Real recursion
    // within the alias-chased type graph is still caught (the fresh set
    // accumulates its own entries). Cross-scope collisions become
    // impossible by construction. Companion in intent to the marshal-
    // side pattern at `crate::marshal::RefVisited`; the extra isolation
    // here is because `resolve_type_def_through_aliases` returns an
    // owned `TypeDef` whose inner Refs are in a source scope opaque to
    // this walker.
    // Descent scope: if we resolved via alias chase, the owned TypeDef's
    // field Refs are in the source (interface-local / instance-local)
    // scope. Track them under `Aliased` so the cycle guard doesn't
    // conflate them with outer-scope entries. Real recursion within the
    // aliased scope is still caught by the visited set; cross-scope
    // false-positives are prevented by the scope tag. The `depth`
    // counter (separate from `visited.len()`) enforces total nesting
    // regardless of scope, so a runaway alias chain still gets stopped.
    let descent_scope = if owned_td.is_some() {
        TypeWalkScope::Aliased
    } else {
        caller_scope
    };
    let effective_visited = visited;
    match td_ref {
        TypeDef::Defined(dvt) => match dvt {
            wasmcm_ir::DefValType::Prim(p) => {
                Ok(matches!(p, PrimValType::String | PrimValType::ErrorContext))
            }
            wasmcm_ir::DefValType::List(_) => Ok(true),
            wasmcm_ir::DefValType::Record(fields) => {
                for f in fields {
                    if type_needs_memory_guarded(component, &f.ty, descent_scope, depth + 1, effective_visited)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            wasmcm_ir::DefValType::Tuple(elements) => {
                for e in elements {
                    if type_needs_memory_guarded(component, e, descent_scope, depth + 1, effective_visited)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            wasmcm_ir::DefValType::Variant(cases) => {
                for c in cases {
                    if let Some(ct) = &c.ty {
                        if type_needs_memory_guarded(component, ct, descent_scope, depth + 1, effective_visited)? {
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            }
            wasmcm_ir::DefValType::Option(inner) => {
                type_needs_memory_guarded(component, inner, descent_scope, depth + 1, effective_visited)
            }
            wasmcm_ir::DefValType::Result { ok, err } => {
                if let Some(o) = ok {
                    if type_needs_memory_guarded(component, o, descent_scope, depth + 1, effective_visited)? {
                        return Ok(true);
                    }
                }
                if let Some(e) = err {
                    if type_needs_memory_guarded(component, e, descent_scope, depth + 1, effective_visited)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            // Flags / Enum / Own / Borrow / Stream / Future / Map /
            // FixedLengthList / ErrorContext arms either fit inside
            // flat slots or are outside M4 (surfaced later at first
            // touch); none of them independently forces the memory
            // convention here.
            _ => Ok(false),
        },
        _ => Ok(false),
    }
}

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

/// M12b — Futures tier A "resolve-then-read" state.
///
/// One [`FutureTable`] entry per `future.new` allocation. Both ends
/// (readable + writable) share the same slot; the state machine tracks
/// which halves are still live and whether the payload has been
/// resolved.
///
/// # Tier-A boundaries
///
/// - **No scheduler.** `future.read` on a `Pending` slot traps rather
///   than yielding to another task. This is the "resolve-then-read
///   invariant" — the writer is expected to have already resolved the
///   slot before the reader consumes it (which is precisely the shape
///   a same-task synchronous guest's task-return-via-future collapses
///   to).
/// - **Single-shot.** A second `future.write` on the same slot traps
///   (`AlreadyResolved`). Cancel-{read,write} are state-only no-ops
///   returning DONE synchronously.
/// - **Payload representation.** Ready slots buffer a [`ComponentValue`]
///   verbatim; the guest-side memory copy from that value is a
///   follow-up (a fuller CM canon-abi lift/lower path is what M12c /
///   M12d wire up). Tier-A guest-invocation of `future.read` /
///   `future.write` with a non-null memory address therefore returns
///   a trap-shaped status; the [`RuntimeInstance::future_resolve`] +
///   [`RuntimeInstance::future_take_ready`] host-side API is the
///   documented path a caller uses to exercise the resolve-then-read
///   round-trip until then.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct FutureHandle(u32);

impl FutureHandle {
    /// Package the raw u32 the guest sees on the wire.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }
    /// Unwrap to the wire-level u32.
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

/// Payload state of a single [`FutureTable`] slot.
#[derive(Debug, Clone)]
pub(crate) enum FuturePayload {
    /// No `future.write` has landed yet; a guest `future.read` traps.
    Pending,
    /// A `future.write` (guest-side or host-side via
    /// [`RuntimeInstance::future_resolve`]) has stashed this value;
    /// the next `future.read` consumes it and transitions to
    /// [`Self::Consumed`].
    Ready(ComponentValue),
    /// A prior read observed the value; further reads trap
    /// (single-shot semantics — futures are consumed on read).
    Consumed,
}

/// A single future-table entry. Both readable and writable ends
/// refer to the same slot; the two `alive` bits fall to zero when
/// the last end drops, at which point the slot itself is released.
#[derive(Debug, Clone)]
pub(crate) struct FutureSlot {
    /// The `future<T>` type index the slot was minted against. Kept
    /// so per-op canons could sanity-check the caller-supplied ty
    /// matches — reserved for a tier-B invariant check; tier A does
    /// not enforce it.
    #[allow(dead_code)]
    pub(crate) ty: TypeIdx,
    /// Payload state.
    pub(crate) payload: FuturePayload,
    /// Whether the readable end has not yet been dropped.
    pub(crate) reader_alive: bool,
    /// Whether the writable end has not yet been dropped.
    pub(crate) writer_alive: bool,
}

/// Handle-tabled futures for a single per-instance canon resource
/// registry.
///
/// Both ends of a future share one slot ordinal — the readable
/// handle is `slot << 1`, the writable handle is `(slot << 1) | 1`.
/// Packing the "which end" bit into the wire handle keeps a single
/// flat u32 space for both sides and lets the drop / cancel canons
/// dispatch on the low bit without a per-op lookup table.
#[derive(Debug, Default)]
pub struct FutureTable {
    /// Sparse slot array; entries go `None` when both ends have
    /// dropped. Grow-only in tier A (no free-list); slot indices stay
    /// stable so any handle whose slot is `None` returns
    /// `StaleHandle`.
    pub(crate) slots: Vec<Option<FutureSlot>>,
}

/// Tier-A error family for futures. Kept private to the runtime —
/// the public surface converts these into [`RuntimeError::Unsupported`]
/// or a `HostFuncCallback` trap with a diagnostic-rich message.
#[derive(Debug, Clone)]
pub(crate) enum FutureError {
    /// The handle names a slot that no longer exists (both ends
    /// dropped, or was never allocated).
    StaleHandle { raw: u32 },
    /// A `future.write` landed on a slot whose payload is already
    /// resolved. Tier A: futures are single-shot.
    AlreadyResolved,
    /// A `future.read` landed on a `Pending` slot. Tier A: no
    /// scheduler — this is the "resolve-then-read invariant" being
    /// violated. Traps with this error.
    ReadPending,
    /// A `future.read` observed a slot whose payload was already
    /// consumed by a prior read.
    AlreadyConsumed,
    /// A drop / read / write op ran on a slot whose corresponding
    /// end was never allocated or was already dropped.
    EndAlreadyDropped {
        /// True for the readable end, false for writable.
        readable: bool,
    },
}

impl core::fmt::Display for FutureError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::StaleHandle { raw } => {
                write!(f, "future handle 0x{raw:x} refers to a released slot")
            }
            Self::AlreadyResolved => f.write_str(
                "future.write on a slot whose payload is already Ready — \
                 tier A is single-shot",
            ),
            Self::ReadPending => f.write_str(
                "future.read on a Pending slot — tier A requires the \
                 resolve-then-read invariant (writer must land the value \
                 before the reader observes it); no scheduler is wired at \
                 M12b to unblock",
            ),
            Self::AlreadyConsumed => f.write_str(
                "future.read on a slot whose payload was already \
                 Consumed — futures are single-shot; a second read is \
                 undefined in the CM spec",
            ),
            Self::EndAlreadyDropped { readable } => {
                let s = if *readable { "readable" } else { "writable" };
                write!(f, "future.drop-{s} on a slot whose {s} end was already dropped")
            }
        }
    }
}

impl FutureTable {
    /// Pack a `(slot, is_writer)` pair into the wire-level u32 handle.
    /// Low bit distinguishes readable (0) from writable (1); slot
    /// index occupies the high 31 bits. Reserved bit budget matches
    /// the tier-A single-instance ceiling — long-lived hosts that
    /// need > 2G futures will need a different packing.
    #[must_use]
    pub fn pack(slot: usize, is_writer: bool) -> u32 {
        #[allow(clippy::cast_possible_truncation)]
        let base = (slot as u32) << 1;
        if is_writer {
            base | 1
        } else {
            base
        }
    }

    /// Reverse of [`Self::pack`].
    #[must_use]
    pub fn unpack(raw: u32) -> (usize, bool) {
        ((raw >> 1) as usize, (raw & 1) == 1)
    }

    /// Allocate a pending future of type `ty` and return the packed
    /// `(readable, writable)` handle pair.
    pub(crate) fn allocate(&mut self, ty: TypeIdx) -> (u32, u32) {
        let slot = self.slots.len();
        self.slots.push(Some(FutureSlot {
            ty,
            payload: FuturePayload::Pending,
            reader_alive: true,
            writer_alive: true,
        }));
        (Self::pack(slot, false), Self::pack(slot, true))
    }

    /// Land a `future.write`. Enforces single-shot semantics —
    /// second-write on a Ready or Consumed slot traps.
    pub(crate) fn write(&mut self, raw: u32, value: ComponentValue) -> Result<(), FutureError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(FutureError::StaleHandle { raw })?;
        if !is_writer {
            // A reader-side handle used to write is a wire error —
            // treat as EndAlreadyDropped on the writable side so the
            // diagnostic points at the mistake.
            return Err(FutureError::EndAlreadyDropped { readable: false });
        }
        if !slot.writer_alive {
            return Err(FutureError::EndAlreadyDropped { readable: false });
        }
        match slot.payload {
            FuturePayload::Pending => {
                slot.payload = FuturePayload::Ready(value);
                Ok(())
            }
            FuturePayload::Ready(_) | FuturePayload::Consumed => {
                Err(FutureError::AlreadyResolved)
            }
        }
    }

    /// Land a `future.read` — Tier A: only Ready slots may be
    /// consumed. Pending traps.
    pub(crate) fn read(&mut self, raw: u32) -> Result<ComponentValue, FutureError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(FutureError::StaleHandle { raw })?;
        if is_writer {
            return Err(FutureError::EndAlreadyDropped { readable: true });
        }
        if !slot.reader_alive {
            return Err(FutureError::EndAlreadyDropped { readable: true });
        }
        // `mem::replace` to swap in Consumed while extracting the
        // value — avoids a clone on the hot path.
        let taken = core::mem::replace(&mut slot.payload, FuturePayload::Consumed);
        match taken {
            FuturePayload::Ready(v) => Ok(v),
            FuturePayload::Pending => {
                // restore Pending — we didn't actually consume.
                slot.payload = FuturePayload::Pending;
                Err(FutureError::ReadPending)
            }
            FuturePayload::Consumed => Err(FutureError::AlreadyConsumed),
        }
    }

    /// Drop one end of a future slot. When both ends have dropped,
    /// the slot's entry is retired to `None` (its ordinal is NOT
    /// reused in tier A — grow-only table).
    pub(crate) fn drop_end(&mut self, raw: u32, readable: bool) -> Result<(), FutureError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let end_matches = if readable { !is_writer } else { is_writer };
        if !end_matches {
            return Err(FutureError::EndAlreadyDropped { readable });
        }
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(FutureError::StaleHandle { raw })?;
        if readable {
            if !slot.reader_alive {
                return Err(FutureError::EndAlreadyDropped { readable: true });
            }
            slot.reader_alive = false;
        } else {
            if !slot.writer_alive {
                return Err(FutureError::EndAlreadyDropped { readable: false });
            }
            slot.writer_alive = false;
        }
        if !slot.reader_alive && !slot.writer_alive {
            // Both ends dropped — release the slot. Ordinal stays
            // allocated (tier A: grow-only) so any leaked handle
            // trips `StaleHandle` cleanly rather than aliasing a
            // future re-mint.
            self.slots[slot_idx] = None;
        }
        Ok(())
    }

    /// Best-effort cancellation. Tier A has no scheduler — cancel is
    /// a state-only no-op that returns DONE synchronously. Kept as a
    /// method so future tiers can widen the semantics without moving
    /// the trampoline.
    #[allow(clippy::unused_self)]
    pub(crate) fn cancel(&self, raw: u32) -> Result<(), FutureError> {
        let (slot_idx, _) = Self::unpack(raw);
        // Only fail on a truly stale handle. Everything else — end
        // dropped, payload already resolved, payload never resolved —
        // becomes a no-op success on the CM DONE status word.
        self.slots
            .get(slot_idx)
            .and_then(Option::as_ref)
            .ok_or(FutureError::StaleHandle { raw })
            .map(|_| ())
    }

    /// Number of currently live slots (both-ends dropped are
    /// excluded). Exposed for tests + host introspection.
    #[must_use]
    pub fn live_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }
}

/// Canonical-ABI status word returned by future.read / future.write /
/// future.cancel-* per CM `CanonicalABI.md` §Async Return Values.
/// Tier A only ever returns DONE (0) or BLOCKED (1); the tier-B
/// ordinals (STARTED / RETURNED-with-count) come with the scheduler.
#[allow(dead_code)]
pub(crate) mod future_status {
    /// The op completed synchronously — this is what tier-A cancel
    /// arms return.
    pub(crate) const DONE: i32 = 0;
    /// The op could not complete synchronously and was queued. Tier
    /// A traps rather than emitting BLOCKED because there is no
    /// scheduler to unblock; kept as a constant for the tier-B
    /// wiring.
    pub(crate) const BLOCKED: i32 = 1;
}

// --------------------------------------------------------------------
// M12e-alpha — Waitable-set primitives.
//
// A `WaitableSet` is a bag of `waitable` handles (futures / streams /
// subtasks). The guest calls `waitable.join` to add a handle, then
// `waitable-set.poll` or `.wait` to observe when any child becomes
// Ready. Tier A (this alpha) implements the state-only shape:
// allocate, join, drop, poll (always NONE); `wait` traps with an
// M12e-beta scheduler pointer. See `docs/m12e-scheduler-design.md`.
//
// Handle representation: waitable-set handles are opaque u32 slot
// indices in a grow-only table. The alpha does not recycle slots so
// a leaked handle trips `StaleHandle` cleanly.
//
// The joined `waitable` handles the alpha stores are opaque —
// interpretation belongs to the future/stream/subtask table the
// handle refers to. A beta scheduler will need typed waitables
// (kind + slot) so wake events can route back; alpha's opaque store
// is upward-compatible (adding a `WaitableKind` field is a bag-tag
// widening, not a shape change).
// --------------------------------------------------------------------

/// A packed handle referring to a [`WaitableSetTable`] slot.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct WaitableSetHandle(u32);

impl WaitableSetHandle {
    /// Package the raw u32 the guest sees on the wire.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }
    /// Unwrap to the wire-level u32.
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

/// One waitable-set slot: an ordered bag of joined waitable handles.
///
/// Order is insertion-order; the beta scheduler is free to walk in
/// any order it likes so long as the observed event ordinal is
/// stable within a `poll` / `wait` call.
#[derive(Debug, Clone, Default)]
pub(crate) struct WaitableSetSlot {
    /// The joined waitables. `u32` because the CM canonical ABI
    /// wire form for waitable handles is a bare u32 — the specific
    /// kind (future readable/writable, stream, subtask) is
    /// determined by which handle table the u32 refers to. Alpha
    /// does not track the kind because `poll` always returns NONE
    /// and `wait` traps before observing; beta will need to.
    pub(crate) waitables: Vec<u32>,
}

/// Handle-tabled waitable sets for a single per-instance canon
/// resource registry.
///
/// Grow-only in alpha — a dropped set stays as `None` in the slots
/// vector so a leaked set handle trips `StaleHandle` cleanly rather
/// than aliasing a re-mint. Beta may add slot recycling once the
/// wake-side subscription graph is in place.
///
/// **Beta.2 wake-side subscription.** The internal `join` helper also
/// records the reverse edge in a `joined_index`, so the internal
/// `sets_for` lookup can return every set a given waitable handle is
/// currently joined to. [`RuntimeInstance::future_resolve`] /
/// [`RuntimeInstance::stream_write_host`] /
/// [`RuntimeInstance::stream_drop_writer`] consult the index and fire
/// the wake sink on every subscribing set — the piece that closes the
/// "host must signal explicitly" gap from beta.1.
#[derive(Debug, Default)]
pub struct WaitableSetTable {
    /// Sparse slot array. Entries go `None` on `drop`; ordinals
    /// stay stable.
    pub(crate) slots: Vec<Option<WaitableSetSlot>>,
    /// Beta.2 reverse index: waitable handle → sets it's joined to.
    /// Populated on [`Self::join`]; consulted by the runtime's
    /// per-op wake dispatch on future/stream state changes.
    /// Entries stay put on set drop (drop refuses non-empty sets in
    /// beta.2), but a stale set-handle in the value vec is treated
    /// as "not currently subscribed" by the wake path.
    pub(crate) joined_index: BTreeMap<u32, Vec<u32>>,
}

/// Error family for the waitable-set primitives. Kept private —
/// public surface converts to `RuntimeError::Unsupported` or a
/// `HostFuncCallback` trap with a diagnostic-rich message.
#[derive(Debug, Clone)]
pub(crate) enum WaitableSetError {
    /// The set handle names a slot that no longer exists (dropped
    /// or was never allocated).
    StaleHandle { raw: u32 },
    /// A `waitable-set.drop` landed on a set whose join list was
    /// non-empty. Alpha refuses; beta may detach + drop.
    DropNonEmpty { raw: u32, len: usize },
    /// A `waitable-set.wait` landed on a set — trap in alpha
    /// because there is no scheduler to suspend into.
    WaitRequiresScheduler,
    /// A `waitable.join` targeted a set that could not accept it —
    /// alpha only fires this on a stale set handle (dedup / kind
    /// checks are beta-only).
    JoinOnStaleSet { raw: u32 },
}

impl core::fmt::Display for WaitableSetError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::StaleHandle { raw } => {
                write!(f, "waitable-set handle 0x{raw:x} refers to a released slot")
            }
            Self::DropNonEmpty { raw, len } => write!(
                f,
                "waitable-set.drop on handle 0x{raw:x} with {len} still-joined waitables — \
                 alpha refuses (spec-strict); a beta scheduler may detach + drop",
            ),
            Self::WaitRequiresScheduler => f.write_str(
                "waitable-set.wait requires a cooperative scheduler that suspends \
                 the calling task until a joined waitable is Ready. M12e-alpha \
                 landed the state-only primitives (see \
                 `docs/m12e-scheduler-design.md` §5) but not the fiber engine — \
                 beta's `scheduler-fiber` cargo feature (recommendation: \
                 corosensei) unblocks this trampoline. `Feature::Async` stays \
                 refused at the eager check for exactly this reason: relaxing it \
                 today would degrade a functional call into a trap rather than a \
                 clean refusal.",
            ),
            Self::JoinOnStaleSet { raw } => write!(
                f,
                "waitable.join on stale waitable-set handle 0x{raw:x}",
            ),
        }
    }
}

impl WaitableSetTable {
    /// Allocate a fresh empty set and return its handle.
    ///
    /// # Panics
    /// If the slot ordinal overflows `u32` (only reachable on hosts
    /// that leak 2^32 sets, which is a diagnostic-worth condition).
    pub(crate) fn allocate(&mut self) -> u32 {
        let idx = self.slots.len();
        assert!(
            u32::try_from(idx).is_ok(),
            "waitable-set handle space exhausted (u32 overflow)",
        );
        self.slots.push(Some(WaitableSetSlot::default()));
        #[allow(clippy::cast_possible_truncation)]
        {
            idx as u32
        }
    }

    /// Push a waitable handle onto the set at `set_handle`.
    /// Beta.2: also records the reverse edge in [`Self::joined_index`]
    /// so the wake-side dispatch on `future.write` / `stream.push` /
    /// subtask completion can look up every subscribing set in O(1).
    pub(crate) fn join(
        &mut self,
        set_handle: u32,
        waitable: u32,
    ) -> Result<(), WaitableSetError> {
        let slot = self
            .slots
            .get_mut(set_handle as usize)
            .and_then(Option::as_mut)
            .ok_or(WaitableSetError::JoinOnStaleSet { raw: set_handle })?;
        slot.waitables.push(waitable);
        // Reverse-index insert — dedupe against the same set to avoid
        // firing the same wake twice on a duplicate join.
        let entry = self.joined_index.entry(waitable).or_default();
        if !entry.contains(&set_handle) {
            entry.push(set_handle);
        }
        Ok(())
    }

    /// Beta.2: every set-handle the given waitable handle is
    /// currently joined into. Stale set handles (dropped since the
    /// join) are filtered out. Empty vec if the waitable was never
    /// joined or every subscribing set has been dropped.
    #[must_use]
    pub(crate) fn sets_for(&self, waitable: u32) -> Vec<u32> {
        let Some(sets) = self.joined_index.get(&waitable) else {
            return Vec::new();
        };
        sets.iter()
            .copied()
            .filter(|s| {
                self.slots
                    .get(*s as usize)
                    .is_some_and(Option::is_some)
            })
            .collect()
    }

    /// Non-blocking check. Alpha returns `None` unconditionally
    /// (no wake-side hookup means no Ready events surface here); beta
    /// walks the joined waitables and returns the first Ready
    /// `(ordinal, payload)` pair — or `None` if the set is genuinely
    /// idle.
    ///
    /// Kept as a method returning `Option` so beta can widen without
    /// moving the trampoline.
    pub(crate) fn poll(
        &self,
        set_handle: u32,
    ) -> Result<Option<(u32, u32)>, WaitableSetError> {
        self.slots
            .get(set_handle as usize)
            .and_then(Option::as_ref)
            .ok_or(WaitableSetError::StaleHandle { raw: set_handle })?;
        // Alpha: no wake-side hookup, so nothing is ever Ready via
        // the set. Returning `Ok(None)` lets the trampoline emit
        // NONE(0) on the CM status word — a spec-strict outcome
        // that a well-behaved guest treats as "try again later".
        Ok(None)
    }

    /// Wait for a Ready waitable. Alpha-shape entry point kept for
    /// the internal cfg-test unit tests that still assert the
    /// state-table's stand-alone refuse behaviour. The public
    /// [`RuntimeInstance::waitable_set_wait`] surface bypasses this
    /// method in M12e-beta.1 so it can consult the scheduler.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn wait(&self, set_handle: u32) -> Result<(u32, u32), WaitableSetError> {
        self.slots
            .get(set_handle as usize)
            .and_then(Option::as_ref)
            .ok_or(WaitableSetError::StaleHandle { raw: set_handle })?;
        Err(WaitableSetError::WaitRequiresScheduler)
    }

    /// Drop a set. Alpha refuses non-empty sets to keep alpha's
    /// state-machine assertions crisp — a leaked waitable would
    /// otherwise silently vanish. Beta may relax this.
    pub(crate) fn drop_set(&mut self, set_handle: u32) -> Result<(), WaitableSetError> {
        let slot = self
            .slots
            .get_mut(set_handle as usize)
            .and_then(Option::as_mut)
            .ok_or(WaitableSetError::StaleHandle { raw: set_handle })?;
        if !slot.waitables.is_empty() {
            return Err(WaitableSetError::DropNonEmpty {
                raw: set_handle,
                len: slot.waitables.len(),
            });
        }
        self.slots[set_handle as usize] = None;
        Ok(())
    }

    /// Number of currently-live waitable sets. Used by tests +
    /// host introspection.
    #[must_use]
    pub fn live_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    /// Whether a given handle names a live slot. Used by
    /// M12e-beta.1's scheduler-aware `waitable-set.wait` trampoline
    /// to short-circuit a stale-handle wait with a crisp diagnostic
    /// before consulting the fiber scheduler.
    #[must_use]
    pub(crate) fn is_live(&self, set_handle: u32) -> bool {
        self.slots
            .get(set_handle as usize)
            .is_some_and(Option::is_some)
    }

    /// Number of waitables currently joined to `set_handle`. Used
    /// by tests + host introspection.
    ///
    /// # Errors
    /// [`WaitableSetError::StaleHandle`] on a released slot.
    pub(crate) fn joined_count(&self, set_handle: u32) -> Result<usize, WaitableSetError> {
        self.slots
            .get(set_handle as usize)
            .and_then(Option::as_ref)
            .map(|s| s.waitables.len())
            .ok_or(WaitableSetError::StaleHandle { raw: set_handle })
    }
}

/// CM canonical-ABI event-code constants for the waitable-set family
/// per `CanonicalABI.md` §Async Return Values. Alpha's `poll`
/// returns NONE unconditionally; the other codes are reserved for
/// the M12e-beta scheduler landing.
#[allow(dead_code)]
/// Ordinal codes the runtime passes as the second argument of a
/// [`WakeSink`] callback. Consumers implementing a wake sink can
/// discriminate the event kind against these constants.
pub mod waitable_event {
    /// Nothing is Ready in the set. `poll` returns this in alpha.
    pub const NONE: i32 = 0;
    /// A subtask returned. Beta code.
    pub const SUBTASK_RETURNED: i32 = 1;
    /// A stream had a read event. Beta code.
    pub const STREAM_READ: i32 = 2;
    /// A future had a read event. Beta code.
    pub const FUTURE_READ: i32 = 3;
}

/// M12d — Streams tier A "bounded buffered producer-then-consumer"
/// state.
///
/// One [`StreamTable`] entry per `stream.new` allocation. Both ends
/// (readable + writable) share the same slot; the slot carries a
/// bounded ring-buffer of [`ComponentValue`] items plus the two
/// alive-bits. When the writer drops with items still buffered, the
/// reader drains them and then sees CLOSED; when the reader drops
/// first the writer's subsequent writes still succeed (the payload is
/// silently discarded at drain) — tier A elides back-pressure into
/// the buffer capacity check.
///
/// # Tier-A boundaries
///
/// - **No scheduler.** `stream.read` on an empty-but-writer-alive
///   slot returns `{count=0, status=BLOCKED}` from the guest side
///   (no scheduler to wake the read); the host-driven
///   [`RuntimeInstance::stream_read_host`] takes what is there
///   without blocking.
/// - **Bounded ring buffer.** [`StreamTable::DEFAULT_CAPACITY`]
///   items; `stream.write` with a full buffer returns `{count=0,
///   status=BLOCKED}` from the guest side.
/// - **Payload representation.** Items are buffered verbatim as
///   [`ComponentValue`]s; the guest-side memory copy (payload lift
///   for `stream.write` and payload lower for `stream.read`) is a
///   follow-up along the same axis as M12c wiring for futures. The
///   host-driven ring-buffer API is the tier-A payload path.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct StreamHandle(u32);

impl StreamHandle {
    /// Package the raw u32 the guest sees on the wire.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }
    /// Unwrap to the wire-level u32.
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

/// A single stream-table entry. Both readable and writable ends refer
/// to the same slot; the two `alive` bits fall to zero when the last
/// end drops, at which point the slot itself is released.
#[derive(Debug)]
pub(crate) struct StreamSlot {
    /// The `stream<T>` type index the slot was minted against. Kept
    /// so per-op canons could sanity-check the caller-supplied ty
    /// matches — reserved for a tier-B invariant check; tier A does
    /// not enforce it.
    #[allow(dead_code)]
    pub(crate) ty: TypeIdx,
    /// Bounded ring buffer of items. FIFO semantics; producer pushes
    /// at the back, consumer pops from the front. Capacity is set at
    /// allocation and enforced by [`StreamTable::push`].
    pub(crate) buffer: alloc::collections::VecDeque<ComponentValue>,
    /// Ring-buffer capacity. Enforced on every push so the producer
    /// sees a clean BLOCKED status word rather than a silent grow.
    pub(crate) capacity: usize,
    /// Whether the readable end has not yet been dropped.
    pub(crate) reader_alive: bool,
    /// Whether the writable end has not yet been dropped.
    pub(crate) writer_alive: bool,
}

/// Handle-tabled streams for a single per-instance canon resource
/// registry.
///
/// Both ends of a stream share one slot ordinal — the readable
/// handle is `slot << 1`, the writable handle is `(slot << 1) | 1`.
/// Same packing as [`FutureTable`] — a downstream tool that pipes
/// futures + streams through the same wire can share a decoder.
#[derive(Debug, Default)]
pub struct StreamTable {
    /// Sparse slot array; entries go `None` when both ends have
    /// dropped. Grow-only in tier A (no free-list); slot indices stay
    /// stable so any handle whose slot is `None` returns
    /// `StaleHandle`.
    pub(crate) slots: Vec<Option<StreamSlot>>,
}

/// Tier-A error family for streams. Kept private to the runtime —
/// the public surface converts these into [`RuntimeError::Unsupported`]
/// or a `HostFuncCallback` trap with a diagnostic-rich message.
#[derive(Debug, Clone)]
pub(crate) enum StreamError {
    /// The handle names a slot that no longer exists (both ends
    /// dropped, or was never allocated).
    StaleHandle { raw: u32 },
    /// A `stream.write` (host-side or guest-side) landed on a slot
    /// whose writable end was already dropped.
    WriterDropped,
    /// A `stream.read` landed on a slot whose readable end was
    /// already dropped.
    ReaderDropped,
    /// A drop op ran on a slot whose corresponding end was never
    /// allocated or was already dropped.
    EndAlreadyDropped {
        /// True for the readable end, false for writable.
        readable: bool,
    },
    /// A guest-side handle used against the wrong end (writer handle
    /// used for read, or reader handle used for write).
    WrongEnd {
        /// True if a reader handle was used where a writer was
        /// expected.
        expected_writer: bool,
    },
}

impl core::fmt::Display for StreamError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::StaleHandle { raw } => {
                write!(f, "stream handle 0x{raw:x} refers to a released slot")
            }
            Self::WriterDropped => f.write_str(
                "stream.write on a slot whose writable end has already been \
                 dropped — the far end has closed the stream",
            ),
            Self::ReaderDropped => f.write_str(
                "stream.read on a slot whose readable end has already been \
                 dropped — this handle can no longer observe items",
            ),
            Self::EndAlreadyDropped { readable } => {
                let s = if *readable { "readable" } else { "writable" };
                write!(f, "stream.drop-{s} on a slot whose {s} end was already dropped")
            }
            Self::WrongEnd { expected_writer } => {
                if *expected_writer {
                    f.write_str("stream op expected a writable handle but got a readable one")
                } else {
                    f.write_str("stream op expected a readable handle but got a writable one")
                }
            }
        }
    }
}

/// Result of a tier-A guest-side `stream.read` observation. See
/// [`StreamTable::observe_read`].
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) enum StreamReadObs {
    /// Buffer is drained and the writable end has been dropped —
    /// the trampoline returns `{count=0, status=CLOSED}`.
    EmptyClosed,
    /// Buffer is drained but the writable end is alive — the
    /// trampoline returns `{count=0, status=BLOCKED}` (no scheduler
    /// to unblock in tier A).
    EmptyOpen,
    /// Buffer has `n` items available; the tier-A trampoline traps
    /// because it cannot lift the payload into guest memory. Use the
    /// host-driven drain API to observe items in tier A.
    ItemsAvailable(usize),
}

/// Result of a tier-A guest-side `stream.write` observation. See
/// [`StreamTable::observe_write`].
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) enum StreamWriteObs {
    /// Ring buffer is full — the trampoline returns `{count=0,
    /// status=BLOCKED}`.
    BufferFull,
    /// Ring buffer has capacity for `n` more items; the tier-A
    /// trampoline traps because it cannot lift the payload out of
    /// guest memory. Use the host-driven push API in tier A.
    Capacity(usize),
}

impl StreamTable {
    /// Default ring-buffer capacity per stream slot. Configurable at
    /// allocate-time by the internal `allocate_with_capacity` helper
    /// for callers inside the runtime that want a different bound;
    /// the default matches the "small bounded producer-then-consumer"
    /// scope in the M12d scoping doc — small enough that back-pressure
    /// is observable in tests, large enough that a typical
    /// http-streaming chunk (a few dozen items) fits without a
    /// re-drain.
    pub const DEFAULT_CAPACITY: usize = 256;

    /// Pack a `(slot, is_writer)` pair into the wire-level u32 handle.
    /// Layout mirrors [`FutureTable::pack`]: low bit distinguishes
    /// readable (0) from writable (1); slot index occupies the high
    /// 31 bits.
    #[must_use]
    pub fn pack(slot: usize, is_writer: bool) -> u32 {
        #[allow(clippy::cast_possible_truncation)]
        let base = (slot as u32) << 1;
        if is_writer {
            base | 1
        } else {
            base
        }
    }

    /// Reverse of [`Self::pack`].
    #[must_use]
    pub fn unpack(raw: u32) -> (usize, bool) {
        ((raw >> 1) as usize, (raw & 1) == 1)
    }

    /// Allocate a fresh stream of type `ty` with the default capacity
    /// and return the packed `(readable, writable)` handle pair.
    pub(crate) fn allocate(&mut self, ty: TypeIdx) -> (u32, u32) {
        self.allocate_with_capacity(ty, Self::DEFAULT_CAPACITY)
    }

    /// Allocate a fresh stream with an explicit ring-buffer capacity.
    pub(crate) fn allocate_with_capacity(
        &mut self,
        ty: TypeIdx,
        capacity: usize,
    ) -> (u32, u32) {
        let slot = self.slots.len();
        self.slots.push(Some(StreamSlot {
            ty,
            buffer: alloc::collections::VecDeque::with_capacity(capacity),
            capacity,
            reader_alive: true,
            writer_alive: true,
        }));
        (Self::pack(slot, false), Self::pack(slot, true))
    }

    /// Host-driven push: append items into the ring buffer up to the
    /// slot's capacity. Returns the number of items accepted; short
    /// counts mean the buffer filled mid-push.
    ///
    /// A writer-side handle is required; a reader-side handle returns
    /// `WrongEnd { expected_writer: true }`. A dropped writer returns
    /// `WriterDropped`; a stale slot returns `StaleHandle`.
    pub(crate) fn push(
        &mut self,
        raw: u32,
        items: impl IntoIterator<Item = ComponentValue>,
    ) -> Result<usize, StreamError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(StreamError::StaleHandle { raw })?;
        if !is_writer {
            return Err(StreamError::WrongEnd { expected_writer: true });
        }
        if !slot.writer_alive {
            return Err(StreamError::WriterDropped);
        }
        let mut accepted = 0usize;
        for item in items {
            if slot.buffer.len() >= slot.capacity {
                break;
            }
            slot.buffer.push_back(item);
            accepted += 1;
        }
        Ok(accepted)
    }

    /// Host-driven drain: pop up to `max` items off the front of the
    /// ring buffer. Returns the drained items in FIFO order.
    ///
    /// A reader-side handle is required; a writer-side handle returns
    /// `WrongEnd { expected_writer: false }`. A dropped reader returns
    /// `ReaderDropped`; a stale slot returns `StaleHandle`.
    pub(crate) fn pop(
        &mut self,
        raw: u32,
        max: usize,
    ) -> Result<Vec<ComponentValue>, StreamError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(StreamError::StaleHandle { raw })?;
        if is_writer {
            return Err(StreamError::WrongEnd { expected_writer: false });
        }
        if !slot.reader_alive {
            return Err(StreamError::ReaderDropped);
        }
        let take = slot.buffer.len().min(max);
        let mut out = Vec::with_capacity(take);
        for _ in 0..take {
            if let Some(v) = slot.buffer.pop_front() {
                out.push(v);
            }
        }
        Ok(out)
    }

    /// Guest-side `stream.read` observation: report the tier-A
    /// status without lifting any payload out of the ring buffer.
    /// See [`StreamReadObs`] for the arms.
    pub(crate) fn observe_read(&mut self, raw: u32) -> Result<StreamReadObs, StreamError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(StreamError::StaleHandle { raw })?;
        if is_writer {
            return Err(StreamError::WrongEnd { expected_writer: false });
        }
        if !slot.reader_alive {
            return Err(StreamError::ReaderDropped);
        }
        if slot.buffer.is_empty() {
            if slot.writer_alive {
                Ok(StreamReadObs::EmptyOpen)
            } else {
                Ok(StreamReadObs::EmptyClosed)
            }
        } else {
            Ok(StreamReadObs::ItemsAvailable(slot.buffer.len()))
        }
    }

    /// Guest-side `stream.write` observation: report the tier-A
    /// status without lifting any payload out of guest memory. See
    /// [`StreamWriteObs`] for the arms.
    pub(crate) fn observe_write(&mut self, raw: u32) -> Result<StreamWriteObs, StreamError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(StreamError::StaleHandle { raw })?;
        if !is_writer {
            return Err(StreamError::WrongEnd { expected_writer: true });
        }
        if !slot.writer_alive {
            return Err(StreamError::WriterDropped);
        }
        let free = slot.capacity.saturating_sub(slot.buffer.len());
        if free == 0 {
            Ok(StreamWriteObs::BufferFull)
        } else {
            Ok(StreamWriteObs::Capacity(free))
        }
    }

    /// Drop one end of a stream slot. When both ends have dropped,
    /// the slot's entry is retired to `None` (its ordinal is NOT
    /// reused in tier A — grow-only table).
    pub(crate) fn drop_end(&mut self, raw: u32, readable: bool) -> Result<(), StreamError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let end_matches = if readable { !is_writer } else { is_writer };
        if !end_matches {
            return Err(StreamError::EndAlreadyDropped { readable });
        }
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(StreamError::StaleHandle { raw })?;
        if readable {
            if !slot.reader_alive {
                return Err(StreamError::EndAlreadyDropped { readable: true });
            }
            slot.reader_alive = false;
        } else {
            if !slot.writer_alive {
                return Err(StreamError::EndAlreadyDropped { readable: false });
            }
            slot.writer_alive = false;
        }
        if !slot.reader_alive && !slot.writer_alive {
            // Both ends dropped — release the slot. Ordinal stays
            // allocated (tier A: grow-only) so any leaked handle
            // trips `StaleHandle` cleanly rather than aliasing a
            // future re-mint.
            self.slots[slot_idx] = None;
        }
        Ok(())
    }

    /// Best-effort cancellation. Tier A has no scheduler — cancel is
    /// a state-only no-op that returns COMPLETED synchronously.
    #[allow(clippy::unused_self)]
    pub(crate) fn cancel(&self, raw: u32) -> Result<(), StreamError> {
        let (slot_idx, _) = Self::unpack(raw);
        // Only fail on a truly stale handle. Everything else — end
        // dropped, buffer full, buffer empty — becomes a no-op success
        // on the CM COMPLETED status word.
        self.slots
            .get(slot_idx)
            .and_then(Option::as_ref)
            .ok_or(StreamError::StaleHandle { raw })
            .map(|_| ())
    }

    /// Number of currently live slots (both-ends dropped are
    /// excluded). Exposed for tests + host introspection.
    #[must_use]
    pub fn live_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    /// Number of items currently buffered for the given handle's
    /// slot. Convenience for tests + observability; returns 0 for a
    /// stale handle rather than an error because the caller's typical
    /// use is "how much can I still drain".
    #[must_use]
    pub fn buffered_count(&self, raw: u32) -> usize {
        let (slot_idx, _) = Self::unpack(raw);
        self.slots
            .get(slot_idx)
            .and_then(Option::as_ref)
            .map_or(0, |s| s.buffer.len())
    }
}

/// Shared resource-table registry for a single [`RuntimeInstance`].
///
/// Owning [`RuntimeInstance`] holds an
/// `Arc<spin::Mutex<CanonResourceRegistry>>` so the two access paths
/// that both need to mutate the tables — the outer `&mut self`
/// canon-lift / drop-resource / call-export code path AND the
/// `'static + Send + Sync` [`HostFuncCallback`] closures the
/// runtime synthesises for `Canon::ResourceNew` / `Canon::ResourceDrop`
/// / `Canon::ResourceRep` core-func imports — reach the same
/// physical BTreeMap.
///
/// The registry is populated at instantiate time (see
/// [`Runtime::instantiate_with_ref_imports`]) *before* the core-instance
/// materialisation loop runs, because that loop can synthesise
/// resource-canon trampolines and each captures a clone of the Arc.
///
/// # Lock discipline
///
/// - `RuntimeInstance::call_export_core` locks around the lower phase
///   of a call, releases the lock before invoking
///   [`HostEngine::call`], and re-locks for the lift phase. Holding
///   the spin-lock across `engine.call` would deadlock the first time
///   the guest invoked a resource-canon trampoline while the outer
///   marshalling still held the lock.
/// - The per-op public methods on [`RuntimeInstance`] (`drop_resource`,
///   `resource_new`, `resource_rep`, `begin_borrow`, `end_borrow`,
///   `transfer_own_to`) lock, delegate to the corresponding inherent
///   method on this struct, and release.
/// - The trampoline closures synthesised by
///   [`RuntimeInstance::synthesize_canon_lower_func`] lock only for the
///   duration of their table op — they never re-enter the engine (dtor
///   invocation from inside a callback is not wired at this
///   milestone; see the ResourceDrop synthesis-time note).
#[derive(Debug)]
pub(crate) struct CanonResourceRegistry {
    /// One table per component-defined resource type, keyed by the
    /// definition-time [`ResourceId`]. Re-projected resource typeidx
    /// slots share the same table via the per-instance
    /// [`InstanceResources::type_idx_to_id`] map.
    ///
    /// Session-14 (m12c follow-up, Option 2): the TypeIdx →
    /// [`ResourceId`] map used to live here too, but a parent-shared
    /// registry then silently merged a nested component's shim
    /// TypeIdx entries into the outer's TypeIdx space (see the
    /// sharpness note removed from `instantiate_with_ref_imports`
    /// at that landing). The map now lives per-instance on
    /// [`InstanceResources`] so shim / outer TypeIdx spaces are
    /// structurally isolated — table sharing (the property the m12c
    /// fix actually needs) stays intact via the shared `tables`
    /// field here.
    pub(crate) tables: BTreeMap<ResourceId, ResourceTable>,
    /// Identity of the owning [`RuntimeInstance`]. Stamped on every
    /// handle minted through this registry so cross-instance drops
    /// surface as [`ResourceError::WrongOwner`].
    pub(crate) owner: InstanceOwner,
    /// M12a: per-instance error-context handle table with slot
    /// recycling.  Mirrors [`ResourceTable`]'s shape (Vec-backed with
    /// a free-list) but carries an owned [`String`] payload rather
    /// than a numeric rep.  Guest-visible handles are `u32` slot
    /// indices.  Sits inside the same registry lock as the resource
    /// tables so a single [`spin::Mutex`] acquire covers both when a
    /// call touches both families (e.g. a lift whose result is
    /// `result<own<T>, error-context>`).  See
    /// [`ErrorContextTable`] for the ops.
    pub(crate) error_contexts: ErrorContextTable,
    /// M12b tier A: per-instance handle table for `future<T>` slots.
    /// Both readable and writable ends dip into the same slot; the
    /// low bit of the packed wire handle distinguishes them. See
    /// [`FutureTable`] for the resolve-then-read invariant + tier-A
    /// boundaries. Sits alongside `tables` because both are (a)
    /// per-instance, (b) mutated from the outer `&mut self` and the
    /// synthesised `HostFuncCallback` trampolines, and (c) discarded
    /// together at instance drop.
    pub(crate) futures: FutureTable,
    /// M12e-alpha: per-instance handle table for `waitable-set` slots.
    /// State-only in alpha — `poll` always emits NONE and `wait`
    /// traps with an M12e-beta scheduler pointer. See
    /// [`WaitableSetTable`] for the tier boundaries and
    /// `docs/m12e-scheduler-design.md` for the fiber-engine
    /// recommendation.
    pub(crate) waitable_sets: WaitableSetTable,
    /// M12d tier A: per-instance handle table for `stream<T>` slots.
    /// Same packing shape as [`FutureTable`] — the low bit of the
    /// wire handle distinguishes readable from writable end. See
    /// [`StreamTable`] for the bounded-ring-buffer producer-then-
    /// consumer invariant + tier-A boundaries.
    pub(crate) streams: StreamTable,
    // §15.7 (option A): the M12c async-task state was moved out of
    // this per-registry field into a per-Runtime
    // [`SharedAsyncTaskTable`] on [`Runtime`]. Trampolines that used
    // to reach `reg.async_task.*` via a locked
    // [`SharedResourceRegistry`] guard now capture their own Arc
    // clone of the runtime table and lock it independently, so
    // outer-with-shim compositions (wit-bindgen 0.60) see the same
    // task table from every instance the composition produces.
}

impl CanonResourceRegistry {
    /// Number of currently-live handles in the resource table backing
    /// `id`.
    fn live_count(&self, id: ResourceId) -> usize {
        self.tables.get(&id).map_or(0, ResourceTable::live_count)
    }

    /// Mint a fresh owning handle stamped with this registry's
    /// [`InstanceOwner`]. Feeds the canon `resource.new T` trampoline
    /// and the M6 lift path. Callers resolve their `TypeIdx` to a
    /// `ResourceId` via [`InstanceResources::resource_id`] before
    /// entering the registry.
    fn new_own(
        &mut self,
        id: ResourceId,
        rep_value: u64,
    ) -> Result<ResourceHandle, RuntimeError> {
        let table = self
            .tables
            .get_mut(&id)
            .ok_or(RuntimeError::UnknownResourceId { id })?;
        Ok(table.new_own(rep_value)?)
    }

    /// Read a handle's `rep_value` without consuming it. Feeds the
    /// canon `resource.rep T` trampoline.
    fn rep(&self, id: ResourceId, handle: ResourceHandle) -> Result<u64, RuntimeError> {
        let table = self
            .tables
            .get(&id)
            .ok_or(RuntimeError::UnknownResourceId { id })?;
        Ok(table.rep(handle)?)
    }

    /// Ownership-checked drop.
    ///
    /// The dtor invocation is deliberately NOT wired here — canon-
    /// resource trampolines invoke this from inside a
    /// [`HostFuncCallback`] closure that has no engine handle, so a
    /// dtor call would need re-entry into
    /// [`HostEngine::call`] mid-callback. The trampoline path returns
    /// the rep value the caller can hand off to whatever dtor plumbing
    /// the outer runtime provides; the outer `&mut self` path
    /// ([`RuntimeInstance::drop_resource`]) still fires the dtor
    /// before delegating to this inner method.
    fn drop_own(
        &mut self,
        id: ResourceId,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        let table = self
            .tables
            .get_mut(&id)
            .ok_or(RuntimeError::UnknownResourceId { id })?;
        let caller = self.owner;
        Ok(table.drop_own_by(handle, caller)?)
    }

    /// §16.9.1 companion to [`Self::drop_own`] for the canon-resource
    /// drop trampoline path: use an explicit `caller`
    /// ([`InstanceOwner`]) instead of `self.owner`. Under wac-plug
    /// composition the shared registry's `self.owner` names the OUTER
    /// (whichever instance first populated the registry), while a
    /// satisfier's guest-side `[resource-drop]T` runs in the
    /// satisfier's instance and must be attributed as such —
    /// otherwise every self-minted drop trips the ownership check.
    /// Kept as a distinct entry point so the M6/M7 direct-drop path
    /// keeps its `self.owner` semantics without a plumbing change.
    fn drop_own_by(
        &mut self,
        id: ResourceId,
        handle: ResourceHandle,
        caller: wasmcm_resources::InstanceOwner,
    ) -> Result<u64, RuntimeError> {
        let table = self
            .tables
            .get_mut(&id)
            .ok_or(RuntimeError::UnknownResourceId { id })?;
        Ok(table.drop_own_by(handle, caller)?)
    }

    /// Ownership-checked borrow start.
    fn begin_borrow(
        &mut self,
        id: ResourceId,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        let table = self
            .tables
            .get_mut(&id)
            .ok_or(RuntimeError::UnknownResourceId { id })?;
        Ok(table.begin_lend(handle, self.owner)?)
    }

    /// Borrow-lease release.
    fn end_borrow(
        &mut self,
        id: ResourceId,
        handle: ResourceHandle,
    ) -> Result<(), RuntimeError> {
        let table = self
            .tables
            .get_mut(&id)
            .ok_or(RuntimeError::UnknownResourceId { id })?;
        Ok(table.end_lend(handle)?)
    }
}

/// M12a: per-instance error-context handle table.
///
/// Mirrors the [`wasmcm_resources::ResourceTable`] shape at a
/// minimum-viable level of fidelity: a dense `Vec` of `Option<String>`
/// slots plus a free-list of previously-dropped indices for slot
/// recycling.  Handles are bare `u32` slot indices — the canon spec
/// (§Error-Context) prescribes no generation-tracking for error-
/// context handles (unlike resource own/borrow which carries a
/// generation to defeat stale-handle forging), so the table stays
/// tag-free.
///
/// Payload is a `String` rather than `Arc<str>` because the M12a.2
/// follow-up wire (guest-memory lift) will populate the string
/// in-place after the slot exists; sharing the payload across
/// callers is a non-goal at this milestone.  A `None` payload marks
/// a slot that was minted by a `error-context.new` trampoline whose
/// invocation-time payload lift is still deferred — see the
/// synthesis notes on
/// [`Runtime::synthesize_error_context_new_trampoline`].
#[derive(Debug, Default)]
pub(crate) struct ErrorContextTable {
    /// Dense slot array.  Index is the guest-visible handle; `Some`
    /// means the slot is live, `None` means recycled (present in
    /// `free`) or newly minted with no payload yet.
    slots: Vec<Option<String>>,
    /// Free-list of dropped slot indices, ready for reuse on the
    /// next `insert`.  Reuse is LIFO to minimise the working set of
    /// live indices in `slots`.
    free: Vec<u32>,
}

impl ErrorContextTable {
    /// Construct an empty table.  Consumers should use
    /// [`Default::default`] where possible; this constructor is kept
    /// public within the crate so the initialisation site inside
    /// [`Runtime::instantiate_with_ref_imports`] reads intentionally.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Insert a payload into a fresh slot, recycling a free index
    /// when one is available.  Returns the guest-visible handle.
    ///
    /// `payload = None` marks a slot minted by
    /// `error-context.new` whose invocation-time payload lift is
    /// deferred (M12a.2).  Host-callers that want a fully-populated
    /// slot pass `Some(msg)`.
    pub(crate) fn insert(&mut self, payload: Option<String>) -> u32 {
        if let Some(idx) = self.free.pop() {
            // Reuse a recycled slot.  Safe because `free` only ever
            // holds indices that were valid at drop time.
            self.slots[idx as usize] = payload;
            return idx;
        }
        // Grow the slot array.  The wasmcm-parser rejects a canon
        // section whose ordinal would overflow `u32`; the same bound
        // applies to error-context handles here.
        let idx = self.slots.len();
        assert!(
            u32::try_from(idx).is_ok(),
            "error-context handle space exhausted (u32 overflow)"
        );
        self.slots.push(payload);
        #[allow(clippy::cast_possible_truncation)]
        {
            idx as u32
        }
    }

    /// Read the debug-message payload for a handle without consuming
    /// the slot.  Returns an empty string for a live slot that has
    /// no payload yet (see [`Self::insert`]).  Fails cleanly on an
    /// unknown or already-dropped handle.
    pub(crate) fn debug_message(&self, handle: u32) -> Result<String, RuntimeError> {
        match self.slots.get(handle as usize) {
            Some(Some(s)) => Ok(s.clone()),
            Some(None) => Ok(String::new()),
            None => Err(RuntimeError::Unsupported(alloc::format!(
                "error-context handle #{handle} is out of range (table len = {})",
                self.slots.len()
            ))),
        }
    }

    /// Drop a handle — vacate the slot and record it on the
    /// free-list for later reuse.  Fails cleanly on an unknown or
    /// already-dropped handle.
    pub(crate) fn drop_handle(&mut self, handle: u32) -> Result<(), RuntimeError> {
        let len = self.slots.len();
        if (handle as usize) >= len {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "error-context handle #{handle} is out of range (table len = {len})",
            )));
        }
        // Reject a double-drop.  A slot that is `None` AND already
        // enqueued on `free` was dropped once and hasn't been reused;
        // a fresh un-populated `insert` also stores `None` but never
        // sits on `free`, so the pair-check disambiguates cleanly.
        if self.slots[handle as usize].is_none() && self.free.contains(&handle) {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "error-context handle #{handle} already dropped",
            )));
        }
        self.slots[handle as usize] = None;
        self.free.push(handle);
        Ok(())
    }

    /// Number of currently-live handles in the table.  Used by the
    /// M12a smoke tests to assert insert / drop round-trip
    /// arithmetic.  A live slot is any index whose payload is
    /// present — a `None` slot is either recycled (on `free`) or
    /// awaiting the M12a.2 guest-memory payload lift.  Both count as
    /// "not observed by the caller" for accounting purposes.
    pub(crate) fn live_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }
}

/// M12c: per-instance async-task state.
///
/// Backs the five concrete async-task canon arms — `task.return`,
/// `context.{get,set}`, `backpressure.{inc,dec}`.  Single-task mode:
/// the runtime treats every canon lift as running one implicit task;
/// there is no scheduler, no fiber engine, no waitables.  A future
/// scheduler-aware tier (M12e) will replace this with a per-`TaskId`
/// shape whose observation surface is identical for host callers who
/// stay in the single-task subset.
///
/// # Single-task correctness rationale
///
/// - `task.return` captures into `return_value`.  There is at most
///   one implicit task in flight per instance, so the "who does the
///   returned value belong to?" ambiguity that a real scheduler
///   would have to resolve does not arise.  A double-call to
///   `task.return` within one guest lift is a wire error (the guest
///   would have called `task.return` twice on the same task) —
///   surface as `TaskReturnAlreadySet` so the diagnostic is
///   attributable.
/// - `context.{get,set}` operate on a per-instance `Vec<Option<u64>>`
///   rather than per-task storage.  In single-task mode the two
///   collapse; every context-slot read/write comes from the one
///   implicit task, and the observation surface (host takes state,
///   host sets state) is identical.  A per-task tier will thread
///   `context` inside a `TaskId`-keyed map without changing the
///   canon-op semantics.
/// - `backpressure.{inc,dec}` maintain an unsigned counter.  No
///   scheduler consults it — the guest can still record hints, and
///   the host-facing `RuntimeInstance::backpressure_count` observes
///   them for a smart embedder.  A tier-B scheduler will consult
///   the same counter before scheduling new work.
/// Task identifier space. Monotonic per-runtime `u32` allocated on
/// [`AsyncTaskTable::begin_task`]. Tier-B: distinct in-flight tasks
/// carry distinct context arrays, so a JSPI-suspended lift's
/// `context.set(0, ptr)` survives across an unwind/resume that re-
/// enters `call_export_async_core` for the callback iteration.
pub(crate) type AsyncTaskId = u32;

/// Reserved id for the implicit task that receives context reads and
/// writes when no explicit task lifecycle is active (i.e. host tests
/// that touch `RuntimeInstance::context_get`/`context_set` directly).
/// Callers that go through [`AsyncTaskTable::begin_task`] get ids
/// starting at 1.
pub(crate) const IMPLICIT_TASK_ID: AsyncTaskId = 0;

/// Per-task storage. Extend this struct as tier-B grows (e.g. add
/// `waitables: Vec<WaitableEntry>` for M12e). Kept small on purpose:
/// creating a fresh entry per lift is the hot path.
#[derive(Debug, Default)]
struct TaskEntry {
    /// Context slots for this task. Grow-on-write; `None` reads back
    /// as zero to match the CM spec's zero-init contract.
    context: Vec<Option<u64>>,
}

#[derive(Debug)]
pub(crate) struct AsyncTaskTable {
    /// Backpressure counter.  Unsigned; `dec` saturates at zero.
    backpressure: u32,
    /// Tier-B per-task storage. Always contains an entry for
    /// [`IMPLICIT_TASK_ID`]; explicit tasks live under monotonic ids
    /// allocated by [`Self::begin_task`].
    tasks: BTreeMap<AsyncTaskId, TaskEntry>,
    /// The currently-in-flight explicit task, or `None` for the
    /// implicit-task fallback. `context.get`/`context.set` route
    /// through this task's [`TaskEntry`].
    current_task: Option<AsyncTaskId>,
    /// Re-entry depth for the currently-in-flight task. §15.9: JSPI
    /// suspend/resume in the browser can cause
    /// `call_export_async_core` to nest inside the callback body's
    /// suspended frame. Without this counter, the nested
    /// [`Self::begin_task`] would silently allocate a fresh id and
    /// strand the outer's context slots. With it, nested begin_task
    /// returns the existing id and increments depth; end_task
    /// decrements and only actually retires the task when depth hits
    /// zero. Behavior on non-nested calls is unchanged (depth cycles
    /// 0 → 1 → 0 per lift).
    current_depth: u32,
    /// Next id to hand out on [`Self::begin_task`]. Starts at 1 (id 0
    /// is [`IMPLICIT_TASK_ID`]).
    next_task_id: AsyncTaskId,
    /// The value captured by the current task's `task.return`.  `None`
    /// if no `task.return` has fired since the last
    /// `Self::clear_return_value` (which the outer host caller invokes
    /// via `RuntimeInstance::take_task_return`).
    return_value: Option<ComponentValue>,
    /// Whether the current task has been marked complete via
    /// `task.return`.  Guest-observable through
    /// `RuntimeInstance::task_return_completed`.
    completed: bool,
}

impl Default for AsyncTaskTable {
    fn default() -> Self {
        let mut tasks = BTreeMap::new();
        tasks.insert(IMPLICIT_TASK_ID, TaskEntry::default());
        Self {
            backpressure: 0,
            tasks,
            current_task: None,
            current_depth: 0,
            next_task_id: IMPLICIT_TASK_ID + 1,
            return_value: None,
            completed: false,
        }
    }
}

/// M12c: dedicated error family for the async-task table, symmetric
/// with [`FutureError`].  Rendered through the same
/// `RuntimeError::Unsupported` diagnostic surface.
#[derive(Debug, Clone)]
pub(crate) enum AsyncTaskError {
    /// A second `task.return` fired within the same lift without an
    /// intervening host take.  Single-task mode: at most one
    /// captured value per task lifetime.
    TaskReturnAlreadySet,
}

impl core::fmt::Display for AsyncTaskError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TaskReturnAlreadySet => f.write_str(
                "task.return fired twice on the same implicit task without a \
                 host-side take — M12c single-task mode captures one value \
                 per task lifetime",
            ),
        }
    }
}

// ---------------------------------------------------------------
// §15.9 diagnostic trace ring.
//
// A fixed-capacity ring of records emitted by `set_context`,
// `get_context`, `begin_task`, and `end_task`. Exposed to the host
// (JS or a native tool) via [`trace_dump`] so the browser spike can
// dump post-panic evidence of exactly what task-id / slot / value
// each op saw. The ring is a static `UnsafeCell` — safe on wasm32-
// unknown-unknown (single-threaded) which is where the browser
// spike runs.
//
// The trace is a pure diagnostic surface — dead code for release
// consumers that never call `trace_dump`. Compiled in unconditionally
// so runtime-guest can export the dump without a cargo feature bit.
// ---------------------------------------------------------------

/// One trace-ring entry. `#[repr(C)]` for a stable wire layout the
/// JS side reads directly from wasm memory. Total 32 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TraceEntry {
    /// Op code — 1=set, 2=get, 3=begin_task, 4=end_task.
    pub op: u8,
    _pad0: [u8; 3],
    pub task_id: u32,
    pub slot: u32,
    _pad1: u32,
    pub value_lo: u64,
    pub value_hi: u64,
}

impl TraceEntry {
    const ZERO: Self = Self {
        op: 0,
        _pad0: [0; 3],
        task_id: 0,
        slot: 0,
        _pad1: 0,
        value_lo: 0,
        value_hi: 0,
    };
}

const TRACE_CAP: usize = 256;
const TRACE_ENTRY_SIZE: usize = core::mem::size_of::<TraceEntry>();

/// Fixed-capacity ring. `cursor` is a MONOTONIC write count (not
/// modulo TRACE_CAP), so the reader can tell whether the ring
/// wrapped and where the oldest entry starts.
pub struct TraceRing {
    entries: [TraceEntry; TRACE_CAP],
    cursor: u32,
}

impl TraceRing {
    const fn new() -> Self {
        Self {
            entries: [TraceEntry::ZERO; TRACE_CAP],
            cursor: 0,
        }
    }
}

struct TraceGlobal {
    inner: UnsafeCell<TraceRing>,
}

// SAFETY: wasm32-unknown-unknown is single-threaded. Native tests
// that touch the ring do so serially through the same static.
#[allow(unsafe_code)]
unsafe impl Sync for TraceGlobal {}

static TRACE: TraceGlobal = TraceGlobal {
    inner: UnsafeCell::new(TraceRing::new()),
};

/// Trace op: `context.set(slot, value)` on active task.
pub const TRACE_OP_SET_CONTEXT: u8 = 1;
/// Trace op: `context.get(slot)` on active task; `value` field is
/// what the read returned.
pub const TRACE_OP_GET_CONTEXT: u8 = 2;
/// Trace op: `begin_task` — `slot` field carries new depth,
/// `value_lo` is 1 if this was a nested reuse (existing task),
/// 0 if a fresh allocation.
pub const TRACE_OP_BEGIN_TASK: u8 = 3;
/// Trace op: `end_task` — `slot` field carries new depth after
/// decrement, `value_lo` is `u64::MAX` if this fired on an
/// already-zero depth (spurious drop / over-end).
pub const TRACE_OP_END_TASK: u8 = 4;

/// Record a diagnostic entry. Cheap: one write into the ring, no
/// allocation. Cursor wraps modulo `TRACE_CAP` for storage but the
/// exposed count is monotonic.
#[allow(unsafe_code)]
pub fn trace_record(op: u8, task_id: u32, slot: u32, value: u64) {
    // SAFETY: single-threaded target; the static is only touched
    // through this function and `trace_dump`, and both hold the
    // reference just long enough for one op.
    unsafe {
        let ring = &mut *TRACE.inner.get();
        let idx = (ring.cursor as usize) % TRACE_CAP;
        ring.entries[idx] = TraceEntry {
            op,
            _pad0: [0; 3],
            task_id,
            slot,
            _pad1: 0,
            value_lo: value,
            value_hi: 0,
        };
        ring.cursor = ring.cursor.wrapping_add(1);
    }
}

/// Copy the ring contents + cursor into `out`. Layout:
///
/// ```text
///   [ TraceEntry × TRACE_CAP | u32 cursor ]
///   = 256 * 32 + 4 = 8196 bytes
/// ```
///
/// Returns the number of bytes actually written (clamped to
/// `out.len()`). Truncating loses tail entries or the cursor — the
/// caller should allocate the full 8196 bytes for a lossless dump.
#[allow(unsafe_code)]
pub fn trace_dump(out: &mut [u8]) -> usize {
    // SAFETY: single-threaded; the read borrow releases before this
    // function returns.
    unsafe {
        let ring = &*TRACE.inner.get();
        let entries_bytes = TRACE_ENTRY_SIZE * TRACE_CAP;
        let total = entries_bytes + 4;
        let n = out.len().min(total);
        let entries_slice = core::slice::from_raw_parts(
            (&ring.entries as *const _) as *const u8,
            entries_bytes,
        );
        let copy_entries = entries_bytes.min(n);
        out[..copy_entries].copy_from_slice(&entries_slice[..copy_entries]);
        if n >= entries_bytes + 4 {
            let cursor_bytes = ring.cursor.to_le_bytes();
            out[entries_bytes..entries_bytes + 4].copy_from_slice(&cursor_bytes);
        }
        n
    }
}

impl AsyncTaskTable {
    /// Which task should host context read/write. Explicit if
    /// [`Self::begin_task`] is active; falls back to
    /// [`IMPLICIT_TASK_ID`] otherwise so direct host tests that
    /// touch context without a lifecycle still round-trip.
    fn active_task(&self) -> AsyncTaskId {
        self.current_task.unwrap_or(IMPLICIT_TASK_ID)
    }

    /// Read a context slot's raw `u64` payload.  Unset slots read
    /// back as zero to match the CM spec's zero-init contract; the
    /// caller narrows to i32 or i64 per the canon op's declared type.
    /// Tier-B: routes through the currently-active task's entry.
    pub(crate) fn get_context(&self, slot: u32) -> u64 {
        let id = self.active_task();
        let value = self
            .tasks
            .get(&id)
            .and_then(|entry| entry.context.get(slot as usize).copied())
            .flatten()
            .unwrap_or(0);
        trace_record(TRACE_OP_GET_CONTEXT, id, slot, value);
        value
    }

    /// Write a context slot.  Grows the active task's context array on
    /// demand. Tier-B: keyed by the currently-active task so a JSPI
    /// suspend/resume that re-enters `call_export_async_core` for the
    /// callback iteration still sees the pointer the lift stashed.
    pub(crate) fn set_context(&mut self, slot: u32, value: u64) {
        let id = self.active_task();
        trace_record(TRACE_OP_SET_CONTEXT, id, slot, value);
        let entry = self.tasks.entry(id).or_default();
        let idx = slot as usize;
        if idx >= entry.context.len() {
            entry.context.resize(idx + 1, None);
        }
        entry.context[idx] = Some(value);
    }

    /// Tier-B: enter an async task scope. Returns the task id whose
    /// context ops (`context.get`/`context.set`) should key against.
    ///
    /// Called from [`RuntimeInstance::call_export_async_core`] at the
    /// start of each async lift. §15.9: nested entry during a
    /// suspended in-flight task (e.g. JSPI resume of a callback body
    /// that re-enters `call_export_async_core`) returns the existing
    /// task id and increments a depth counter. The outer's
    /// `end_task` decrements; the entry only retires when depth hits
    /// zero. Non-nested calls behave exactly as before (0 → 1 → 0).
    ///
    /// The nested-reuse path is why the browser counter's mount
    /// stopped tripping wit-bindgen's
    /// `assert!(!state.is_null())` in the inline-callback body:
    /// before this change, a nested begin_task would allocate a
    /// fresh id and strand the outer's `context.set(state)` pointer.
    pub(crate) fn begin_task(&mut self) -> AsyncTaskId {
        if let Some(existing) = self.current_task {
            self.current_depth = self.current_depth.saturating_add(1);
            trace_record(TRACE_OP_BEGIN_TASK, existing, self.current_depth, 1);
            return existing;
        }
        let id = self.next_task_id;
        self.next_task_id = self.next_task_id.saturating_add(1);
        self.tasks.insert(id, TaskEntry::default());
        self.current_task = Some(id);
        self.current_depth = 1;
        self.return_value = None;
        self.completed = false;
        trace_record(TRACE_OP_BEGIN_TASK, id, 1, 0);
        id
    }

    /// Tier-B: exit an async task scope. Symmetric with
    /// [`Self::begin_task`]. Decrements the re-entry depth counter;
    /// only actually retires the current task's per-task storage
    /// when depth hits zero — so a JSPI-driven nested exit does not
    /// prematurely clear the outer's context.
    ///
    /// Idempotent when no task is in flight (depth already zero).
    pub(crate) fn end_task(&mut self) {
        let cur = self.current_task.unwrap_or(0);
        if self.current_depth == 0 {
            trace_record(TRACE_OP_END_TASK, cur, 0, u64::MAX);
            return;
        }
        self.current_depth -= 1;
        trace_record(TRACE_OP_END_TASK, cur, self.current_depth, 0);
        if self.current_depth == 0 {
            if let Some(id) = self.current_task.take() {
                self.tasks.remove(&id);
            }
        }
    }

    /// Diagnostic accessor — the id of the currently-active task, or
    /// `None` when running against the implicit fallback. Used by
    /// tier-B regression tests to observe that `begin_task`/`end_task`
    /// bracket the lift.
    #[cfg(test)]
    pub(crate) fn current_task(&self) -> Option<AsyncTaskId> {
        self.current_task
    }


    /// Bump the backpressure counter.  Saturating on `u32::MAX`.
    pub(crate) fn backpressure_inc(&mut self) {
        self.backpressure = self.backpressure.saturating_add(1);
    }

    /// Decrement the backpressure counter.  Saturating at zero — a
    /// spurious over-decrement is a benign bookkeeping race in
    /// single-task mode (see the struct-level rationale).
    pub(crate) fn backpressure_dec(&mut self) {
        self.backpressure = self.backpressure.saturating_sub(1);
    }

    /// Current backpressure counter.
    pub(crate) const fn backpressure_count(&self) -> u32 {
        self.backpressure
    }

    /// Capture a `task.return` value.  Fails cleanly on a second
    /// call within the same task lifetime — that would either drop
    /// the earlier value silently or clobber it; both are wrong.
    pub(crate) fn set_return_value(
        &mut self,
        value: ComponentValue,
    ) -> Result<(), AsyncTaskError> {
        if self.completed {
            return Err(AsyncTaskError::TaskReturnAlreadySet);
        }
        self.return_value = Some(value);
        self.completed = true;
        Ok(())
    }

    /// Consume the captured `task.return` value.  Returns `None` if
    /// no `task.return` has fired since the last take (or the
    /// instance is fresh).  Clears the `completed` flag so the next
    /// task can capture cleanly.
    pub(crate) fn take_return_value(&mut self) -> Option<ComponentValue> {
        self.completed = false;
        self.return_value.take()
    }

    /// Whether the current implicit task has fired `task.return`.
    pub(crate) const fn task_return_completed(&self) -> bool {
        self.completed
    }

    /// Legacy tier-A entrypoint retained for direct-host tests that
    /// wrote against the pre-tier-B API. Tier-B replaced the shared
    /// per-instance context array with per-task entries, so "reset"
    /// now means "drop any in-flight task and clear the implicit
    /// fallback's slots". Prefer [`Self::begin_task`] /
    /// [`Self::end_task`] in new code — those bracket the lifetime
    /// wit-bindgen-rt's async_support actually cares about.
    #[allow(dead_code)] // tier-B subsumes this; kept for the reset-still-works regression test
    pub(crate) fn reset_for_new_task(&mut self) {
        // Force full teardown regardless of depth — the legacy caller
        // wants a clean slate, not depth-aware end_task semantics.
        if let Some(id) = self.current_task.take() {
            self.tasks.remove(&id);
        }
        self.current_depth = 0;
        if let Some(entry) = self.tasks.get_mut(&IMPLICIT_TASK_ID) {
            entry.context.clear();
        }
        self.return_value = None;
        self.completed = false;
    }
}

/// Shorthand for the `Arc<Mutex<...>>` shape the trampolines capture.
pub(crate) type SharedResourceRegistry = Arc<nospin::Mutex<CanonResourceRegistry>>;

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
pub type ImportedResourceDropObserver =
    Arc<dyn Fn(ResourceHandle) + Send + Sync + 'static>;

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
        let observer_count = self.imported_drop_observers.try_lock().map_or(0, |m| m.len());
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

/// §15.7 (option A): per-Runtime async-task table shared across every
/// [`RuntimeInstance`] the runtime produces — outer + nested alike.
///
/// M12c is single-task-per-runtime by design, so a shared table doesn't
/// need per-instance task-id namespacing. The sharing is load-bearing
/// because wit-bindgen 0.60's outer-with-shim composition synthesizes
/// the `[task-return]` trampoline against the OUTER instance at
/// instantiate time, then routes `call_export` through the NESTED
/// instance's dispatch loop — before this alias, the guest wrote to the
/// outer's table while the loop read from the nested's, and every M12c
/// end-to-end test silently missed. See
/// `docs/m12c-call-export-async-lift.md` §15.7.
pub(crate) type SharedAsyncTaskTable = Arc<nospin::Mutex<AsyncTaskTable>>;

/// RAII guard that ends the in-flight task on scope exit. Held by
/// [`RuntimeInstance::call_export_async_core`] so every `?` error
/// path and the callback-cap timeout still cycles the task id, which
/// keeps the next lift's `begin_task` from tripping its single-task
/// debug_assert and prevents `tasks` from leaking entries.
struct AsyncTaskGuard {
    table: SharedAsyncTaskTable,
}

impl Drop for AsyncTaskGuard {
    fn drop(&mut self) {
        self.table.lock().end_task();
    }
}

/// Per-component runtime state produced by [`Runtime::instantiate`].
pub struct RuntimeInstance {
    /// The parsed component, held live so the recursive type-walker
    /// in [`crate::marshal`] can chase `TypeIdx` references at call
    /// time. `Arc` because callers may want to keep a handle for
    /// their own introspection.
    component: Arc<Component>,
    /// Compiled core modules keyed by [`wasmcm_ir::CoreModuleIdx`].
    #[allow(dead_code)]
    modules: Vec<ModuleHandle>,
    /// Instantiated core instances keyed by
    /// [`wasmcm_ir::CoreInstanceIdx`].
    #[allow(dead_code)]
    core_instances: Vec<RuntimeCoreInstance>,
    /// Name → resolved canon-lift export.
    exports: BTreeMap<String, ExportBinding>,
    /// M5 post-return debt tracker. `Some` iff a
    /// [`Self::call_export_no_auto_post_return`] invocation is
    /// outstanding — i.e. its post-return has not yet fired via
    /// [`Self::consume_result_and_post_return`].
    ///
    /// The default [`Self::call_export`] path never leaves debt: it
    /// invokes post-return automatically as part of the same call.
    post_return_debt: Option<PendingPostReturn>,
    /// Cumulative count of post-return invocations across this
    /// instance's lifetime. Exposed via
    /// [`Self::post_return_invocation_count`] so tests can assert on
    /// the invocation actually happening without needing a spy on the
    /// guest side.
    post_return_invocation_count: usize,
    /// M6 identity of this instance in the parent [`Runtime`]'s
    /// space. Stamped on every entry in [`Self::resources`] at mint
    /// time, so any ownership-checked access
    /// ([`Self::drop_resource`], [`Self::begin_borrow`],
    /// [`Self::transfer_own_to`]) can reject a cross-instance action
    /// with a clean [`ResourceError::WrongOwner`].
    ///
    /// Kept as a plain field alongside the shared registry (which also
    /// caches the owner internally) so the cross-instance transfer
    /// path can read both sides' identities without acquiring either
    /// mutex.
    owner: InstanceOwner,
    /// Per-instance resource-side context — the (potentially
    /// parent-shared) [`SharedResourceRegistry`] paired with this
    /// instance's own [`TypeIdx`] → [`ResourceId`] map. See
    /// [`InstanceResources`] for the sharing / isolation split and
    /// [`CanonResourceRegistry`] for the registry's lock discipline.
    pub(crate) resources: InstanceResources,
    /// §15.7 (option A): the runtime-scoped async-task table. Clone
    /// of [`Runtime::async_task`] threaded through the composition
    /// path so every RuntimeInstance in a runtime — outer + nested —
    /// sees the SAME table. Trampolines (`task.return`, `context.*`,
    /// `backpressure.*`) capture their own Arc clone at synthesis
    /// time; the accessor methods below lock this handle instead of
    /// the resources registry.
    pub(crate) async_task: SharedAsyncTaskTable,
    /// M6 destructor cache: for every defined resource whose
    /// `(resource (rep i32) (dtor F))` declares a destructor, we
    /// stash the resolved [`FuncHandle`] once at instantiate time.
    /// [`Self::drop_resource`] consults this map and invokes the
    /// dtor with the entry's rep BEFORE reclaiming the slot. Empty
    /// when no defined resource in the component declares a `dtor`.
    resource_dtors: BTreeMap<ResourceId, FuncHandle>,
    /// M7: the per-import satisfactions recorded at instantiate time.
    /// Empty when the component declared no component-level imports.
    /// See [`ImportSatisfaction`] for what each row carries.
    import_satisfactions: Vec<ImportSatisfaction>,
    /// M7: nested-component instances materialised from
    /// [`Component::component_instances`] in wire order — one entry
    /// per `ComponentInstance::Instantiate`. Empty for a leaf
    /// component with no nested-component instantiations. Delegate
    /// export bindings (see [`ExportBindingKind::Delegate`]) look up
    /// their target instance here.
    nested_instances: Vec<RuntimeInstance>,
    /// M10 R1: how many of this instance's canon-lift exports carry a
    /// compiled [`GeneratedAdapter::Compiled`] binding. Populated once
    /// at instantiate time; equals the number of `Local` bindings
    /// whose `(FuncType, opts)` shape the R1 generator + host engine
    /// accepted.
    ///
    /// Tests use this to assert the generator/wiring path is active
    /// without instrumenting the interior of `bind_local_export`.
    adapter_generated_count: usize,
    /// M10 R1: cumulative count of [`Self::call_export`] invocations
    /// whose target export was a `Local` binding with a compiled
    /// adapter present. Since the R1 follow-through landed the actual
    /// dispatch wiring ([`wasmcm_host_api::ExternBinding::CoreFunc`]),
    /// this counter now bumps in lockstep with [`Self::adapter_used_count`]
    /// for every eligible call. The two-counter split is preserved so
    /// a future round routing some shapes back through the interpreter
    /// (for policy reasons — trap-observing, breakpoints, etc.) can
    /// re-introduce a "would-have-used" ratio without churning the
    /// observability contract.
    adapter_available_call_count: usize,
    /// M10 R1: cumulative count of [`Self::call_export`] invocations
    /// that actually dispatched through the generated adapter. Bumps
    /// alongside [`Self::adapter_available_call_count`] now that the
    /// wiring uses [`wasmcm_host_api::ExternBinding::CoreFunc`] to
    /// bind the target func directly into the adapter's import slot
    /// (no host-callback round trip).
    adapter_used_count: usize,
    /// M10 R3 (ADR-007): cumulative count of [`Self::call_export`]
    /// invocations where a compiled adapter existed AND the
    /// precompiled marshal plan short-circuited past the adapter
    /// frame (calling `core_func` directly instead of `adapter_func`).
    /// Bumps alongside [`Self::adapter_available_call_count`], and is
    /// disjoint from [`Self::adapter_used_count`] — the two together
    /// account for every "adapter was compiled" call.
    ///
    /// This is R3's honest observability wire: for the plan-covered
    /// arms, the adapter frame contributes nothing on top of a direct
    /// core-func call, so R3 skips it. See ADR-007 §Consequences.
    adapter_bypassed_by_plan_count: usize,
    /// M12e-beta.2: wake sink for auto-signalling waitable sets when
    /// futures / streams / subtasks change state. `None` when no
    /// scheduler has been attached. The closure is invoked from
    /// [`Self::future_resolve`] / [`Self::stream_write_host`] /
    /// [`Self::stream_drop_writer`] for every set the affected
    /// waitable has been joined into. Callers wire it to
    /// [`AsyncScheduler::signal_set_ready`] at attach time; see the
    /// module doc for the wiring pattern.
    ///
    /// Uses an `Arc<dyn Fn(...)>` rather than a `Box<dyn FnMut(...)>`
    /// so the closure can capture an `Arc<Mutex<AsyncScheduler>>` and
    /// interior-mutably signal without needing `&mut self` on the
    /// runtime instance.
    wake_sink: Option<WakeSink>,
    /// Tier-B / M12e-alpha: per-instance wake queue keyed by waitable-
    /// set handle. Populated by [`Self::fire_wake_on_sets`] alongside
    /// any external [`Self::wake_sink`] dispatch; drained by
    /// [`Self::call_export_async_core`]'s callback loop when it
    /// interprets a `CALLBACK_CODE_WAIT` / `_POLL` return from the
    /// guest. Lets the runtime service the guest's waitable-set.wait
    /// requests locally without needing an external scheduler on the
    /// stack — the shortcut path in the M12c holdout doc's follow-up
    /// discussion.
    wake_queue: Arc<nospin::Mutex<BTreeMap<u32, VecDeque<(u32, u32, u32)>>>>,
    /// ADR-015 INV-1: clone of the parent [`Runtime`]'s
    /// [`reentrancy::ReentrancyGuard`]. Consulted from
    /// [`Self::call_export_core`] on entry (see the `try_enter` call
    /// there). Cloning gives a per-instance handle that shares the
    /// same runtime-scoped set — Gap C coverage depends on the set
    /// being shared, so a nested [`RuntimeInstance`] materialised by
    /// [`Runtime::instantiate_with_ref_imports`] receives the same
    /// [`Arc`]-backed guard as its outer.
    reentrancy: reentrancy::ReentrancyGuard,
}

/// M12e-beta.2 wake-sink closure type. Fired on every waitable-state
/// change with `(set_handle, ordinal, payload)`. `ordinal` is one of
/// the [`waitable_event`] codes (FUTURE_READ / STREAM_READ /
/// SUBTASK_RETURNED); `payload` is the wire-level waitable handle
/// (reader end for futures/streams) so the guest's `waitable-set.wait`
/// resume can name which specific waitable fired.
pub type WakeSink = Arc<dyn Fn(u32, u32, u32) + Send + Sync + 'static>;

impl core::fmt::Debug for RuntimeInstance {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RuntimeInstance")
            .field("owner", &self.owner)
            .field("export_count", &self.exports.len())
            .field("core_instances", &self.core_instances.len())
            .field("nested_instances", &self.nested_instances.len())
            .field("post_return_invocation_count", &self.post_return_invocation_count)
            .field("adapter_generated_count", &self.adapter_generated_count)
            .field("adapter_used_count", &self.adapter_used_count)
            .field("wake_sink_attached", &self.wake_sink.is_some())
            .finish()
    }
}

impl RuntimeInstance {
    /// The names of every export we successfully bound at
    /// instantiation time.
    #[must_use]
    pub fn export_names(&self) -> Vec<&str> {
        self.exports.keys().map(String::as_str).collect()
    }

    /// D-009 (elena-wasm) pre-empt export list. Walks the export
    /// table and returns every name classified as
    /// [`PreemptClass::Preempt`] by
    /// [`PreemptClass::for_export_name`] — today that is any name
    /// beginning with the byte prefix `"cancel-"`.
    ///
    /// The classification is a pure function of the export name so a
    /// mis-spelled preempt method (`cancelfoo`, `Cancel-foo`, or
    /// `foo-cancel-x`) does NOT appear in this list — it gets the
    /// classic Gap-A / Gap-C rejection at dispatch time rather than
    /// silently receiving preempt semantics. That is the "verifiable
    /// at boot" property D-009 relies on for the prefix-only shape.
    ///
    /// Exposed so tests + runtime introspection tools can enumerate
    /// the preempt surface without having to grep exports themselves.
    /// The list is computed each call (cheap: it is one linear pass
    /// over the export map).
    #[must_use]
    pub fn preempt_export_names(&self) -> Vec<&str> {
        self.exports
            .keys()
            .filter(|name| PreemptClass::for_export_name(name) == PreemptClass::Preempt)
            .map(String::as_str)
            .collect()
    }

    /// D-009 audit accessor: how many times a preempt call bypassed
    /// the MAY_ENTER guard on the shared runtime-scoped
    /// [`reentrancy::ReentrancyGuard`] since the parent runtime was
    /// created. Monotonic — every instance in the same runtime sees
    /// the same counter (they share the guard via `Arc`).
    ///
    /// Operators can poll this to observe the `cancel-*` fast path
    /// firing; tests use it to assert that a preempt call actually
    /// took the bypass branch (versus falling through the normal
    /// insert path when the outer owner was not already active).
    #[must_use]
    pub fn preempt_bypass_count(&self) -> usize {
        self.reentrancy.bypass_count()
    }

    /// Holdout-3 probe: look up an inline-core-instance func export by
    /// name and return its [`FuncHandle`], if any.
    ///
    /// The runtime's normal invocation path is
    /// [`Self::call_export`] / [`Self::call_scalar_export`], which
    /// consume component-level exports.  The canon-lower trampoline
    /// synthesized by the runtime's internal `synthesize_canon_lower_func`
    /// helper lives one level below that — it's a core-func handle bound
    /// into the bag-of-exports side of an internal inline core-instance
    /// variant.  For tests that want to invoke that handle end-to-end
    /// without building a full component-level lift on top, this probe
    /// walks every inline instance and returns the first matching entry.
    #[must_use]
    pub fn inline_core_func_handle_for_probe(&self, name: &str) -> Option<FuncHandle> {
        for ci in &self.core_instances {
            if let RuntimeCoreInstance::Inline(inline) = ci {
                if let Some(h) = inline.funcs.get(name) {
                    return Some(*h);
                }
            }
        }
        None
    }

    /// ADR-0026 (wasmos) §F.6e step 4a — walk this instance's core
    /// instances and return the first [`MemoryHandle`] whose export
    /// name matches `name`.
    ///
    /// Enables a caller (embedder) to source a real workload memory
    /// handle to pass into
    /// [`Runtime`]'s `wasmcm_host_provider_attach_memory` companion
    /// export so a memory-mode host-provider can lift/lower
    /// aggregate params/results through the workload's own linear
    /// memory + `cabi_realloc`. Without this accessor, the only
    /// available `u64`s are stub sentinels the runtime would
    /// dispatch against — non-functional for anything beyond a
    /// scalar-flat callback.
    ///
    /// The walk covers both [`RuntimeCoreInstance`] flavours:
    /// - `Engine(InstanceHandle)` rows delegate to
    ///   [`HostEngine::instance_export_memory`] against the host
    ///   engine (may issue a host round-trip on some adapters).
    /// - `Inline(InlineCoreInstance)` rows consult the
    ///   already-resolved `mems: BTreeMap<String, MemoryHandle>`
    ///   map directly.
    ///
    /// Returns `Ok(None)` if no core instance exports a memory of
    /// this name (typical for a workload with only a "cabi" module
    /// that doesn't re-export the primary memory under a lookup
    /// name — passing the wrong name is a caller bug, not an
    /// engine error).
    ///
    /// # Errors
    ///
    /// Propagates any [`wasmcm_host_api::Error`] the engine surfaces
    /// on the `Engine` branch (typically only for stale handles).
    pub fn find_core_export_memory<E: HostEngine>(
        &self,
        engine: &E,
        name: &str,
    ) -> Result<Option<MemoryHandle>, wasmcm_host_api::Error> {
        for ci in &self.core_instances {
            match ci {
                RuntimeCoreInstance::Engine(inst) => {
                    if let Some(m) = engine.instance_export_memory(*inst, name)? {
                        return Ok(Some(m));
                    }
                }
                RuntimeCoreInstance::Inline(inline) => {
                    if let Some(m) = inline.mems.get(name).copied() {
                        return Ok(Some(m));
                    }
                }
            }
        }
        Ok(None)
    }

    /// ADR-0026 (wasmos) §F.6e step 4a — walk this instance's core
    /// instances and return the first [`FuncHandle`] whose export
    /// name matches `name`.
    ///
    /// Companion to [`Self::find_core_export_memory`]; used to
    /// source the workload's `cabi_realloc` handle for a
    /// `wasmcm_host_provider_attach_memory` call.
    ///
    /// The walk covers both [`RuntimeCoreInstance`] flavours,
    /// mirroring [`Self::find_core_export_memory`].
    ///
    /// Returns `Ok(None)` if no core instance exports a func of
    /// this name.
    ///
    /// # Errors
    ///
    /// Propagates any [`wasmcm_host_api::Error`] the engine surfaces
    /// on the `Engine` branch.
    pub fn find_core_export_func<E: HostEngine>(
        &self,
        engine: &E,
        name: &str,
    ) -> Result<Option<FuncHandle>, wasmcm_host_api::Error> {
        for ci in &self.core_instances {
            match ci {
                RuntimeCoreInstance::Engine(inst) => {
                    if let Some(f) = engine.instance_export_func(*inst, name)? {
                        return Ok(Some(f));
                    }
                }
                RuntimeCoreInstance::Inline(inline) => {
                    if let Some(f) = inline.funcs.get(name).copied() {
                        return Ok(Some(f));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Test-only probe returning a reference to the nested
    /// component-instance at ordinal `idx` (into this instance's
    /// [`Self::nested_instances`] vector, populated in wire order by
    /// [`Component::component_instances`]).
    ///
    /// The main runtime dispatch path never needs this — every
    /// nested export the outer re-exports is bound via
    /// [`ExportBinding`] and reached through the outer's own
    /// `call_export` surface. But regression tests for
    /// composition-time behaviour (in particular the m12c-follow-up
    /// parent-registry-adoption fix in
    /// [`build_resource_id_index`]'s parent arm) need to observe
    /// per-nested state that the outer's public API does not
    /// project — e.g. the nested's own
    /// [`InstanceResources::type_idx_to_id`] mapping through
    /// [`Self::resource_live_count`]. Follows the same "test-only
    /// probe" precedent as
    /// [`Self::inline_core_func_handle_for_probe`].
    #[must_use]
    pub fn nested_instance_for_probe(&self, idx: usize) -> Option<&RuntimeInstance> {
        self.nested_instances.get(idx)
    }

    /// How many times any export's `post-return` opt has fired on
    /// this instance since it was created. Tests use this to assert
    /// that a lift with a `(post-return F)` opt actually invokes
    /// `F` without needing to instrument the guest.
    #[must_use]
    pub const fn post_return_invocation_count(&self) -> usize {
        self.post_return_invocation_count
    }

    /// The currently-outstanding post-return debt, if any. Only
    /// populated by the manual-mode entry point
    /// (`call_export_no_auto_post_return` — scaffolded but not
    /// exposed at M5). The automatic [`Self::call_export`] path
    /// clears debt inline, so this is `None` after every successful
    /// call.
    #[must_use]
    pub const fn pending_post_return(&self) -> Option<&PendingPostReturn> {
        self.post_return_debt.as_ref()
    }

    /// This instance's [`InstanceOwner`] ordinal. Stable for the
    /// lifetime of the instance; each [`Runtime::instantiate_with_imports`]
    /// call mints a fresh one.  Exposed so ADR-015 tests can drive the
    /// runtime-scoped MAY_ENTER guard against a known identity.
    #[must_use]
    pub const fn owner(&self) -> InstanceOwner {
        self.owner
    }

    /// Trap-recovery: force-release this instance's entry on the
    /// runtime-scoped MAY_ENTER guard.
    ///
    /// [`Self::call_export`] and its manual-mode sibling acquire an
    /// [`reentrancy::EntryTicket`] whose RAII `Drop` clears the entry
    /// on any normal or `?`-propagated return. On
    /// `wasm32-unknown-unknown` guest targets a wasm trap or Rust
    /// panic (both lower to `unreachable`) unwinds the wasm stack
    /// WITHOUT running Rust destructors, so a call interrupted by
    /// such a trap leaves `self.owner` in the guard's active set
    /// forever — every subsequent `call_export` on this instance then
    /// fails with [`RuntimeError::ReentryIntoInstance`].
    ///
    /// This method is the escape hatch for a recovery caller that
    /// observed the trap (typically a JS-side `try/catch` on the
    /// promising-wrapped export, since that boundary sees rejected
    /// promises the wasm stack cannot). Returns `true` iff a stale
    /// entry was actually removed.
    ///
    /// # When NOT to call this
    ///
    /// Never call this while a legitimate `call_export` is JSPI-parked
    /// — see [`reentrancy::ReentrancyGuard::force_release_stale`] for
    /// the discipline. Callers who cannot distinguish parked-from-
    /// trapped stacks should not invoke this method.
    pub fn force_release_reentry_entry_for_recovery(&self) -> bool {
        self.reentrancy.force_release_stale(self.owner)
    }

    /// Wall 11: look up an [`ExportBindingKind::ImportedFunc`] binding
    /// by name and return its resolved [`FuncHandle`] plus the
    /// component-level func type. `None` if the export doesn't exist
    /// or is not an ImportedFunc binding.
    ///
    /// Crate-private because the callable it exposes has no
    /// canonical-ABI lift/lower shell — feeding it directly to
    /// arbitrary hosts would bypass every marshalling seam. The
    /// runtime-internal canon-lower target walker consumes it under a
    /// scalar-only signature discipline enforced by the calling code.
    ///
    /// Wall 7 followup: the live call sites now go through
    /// [`Self::imported_func_handle_and_opts`] which additionally
    /// returns the outer canon-lift's opts (needed to bridge the
    /// LIFT/LOWER retptr direction with the lift-to-lower adapter).
    /// This method is retained for callers that only need the raw
    /// handle + func_ty pair — none exist today, hence the
    /// `#[allow(dead_code)]`, but the accessor is kept as part of the
    /// documented crate surface for downstream integration tests /
    /// future sandwich-only callers that don't require the opts.
    #[allow(dead_code)]
    pub(crate) fn imported_func_handle(&self, name: &str) -> Option<(FuncHandle, FuncType)> {
        match &self.exports.get(name)?.kind {
            ExportBindingKind::ImportedFunc(b) => Some((b.handle, b.func_ty.clone())),
            _ => None,
        }
    }

    /// Wall 7 (lift-to-lower adapter): companion to
    /// [`Self::imported_func_handle`] that also returns the outer's
    /// canon-lift opts — captured on the shim's
    /// [`ImportedFuncBinding`] at instantiate time (see
    /// [`RefImportSource::Func::canon_opts`]) when the outer's
    /// canon-lift resolved cleanly. `None` on the outer opts side means
    /// the outer's fixture didn't materialise a callable core func (M4
    /// Wall-5 shape) — the adapter walker refuses cleanly in that
    /// case and the sandwich (scalar-only) path stays open.
    ///
    /// Crate-private for the same reason
    /// [`Self::imported_func_handle`] is: the returned handle has no
    /// canonical-ABI shell; the runtime-internal canon-lower target
    /// walker consumes it under the wall-6 shape check + wall-7
    /// adapter-synth discipline.
    pub(crate) fn imported_func_handle_and_opts(
        &self,
        name: &str,
    ) -> Option<(FuncHandle, FuncType, Option<ResolvedCanonOpts>)> {
        match &self.exports.get(name)?.kind {
            ExportBindingKind::ImportedFunc(b) => Some((
                b.handle,
                b.func_ty.clone(),
                b.local.as_ref().map(|l| l.canon_opts),
            )),
            _ => None,
        }
    }

    /// The parsed component this instance was built from.
    #[must_use]
    pub fn component(&self) -> &Component {
        &self.component
    }

    /// M7: how many component-level imports were satisfied when this
    /// instance was built. Zero for a top-level component with no
    /// imports; positive when
    /// [`Runtime::instantiate_with_imports`] populated the diary.
    #[must_use]
    pub fn satisfied_import_count(&self) -> usize {
        self.import_satisfactions.len()
    }

    /// M10 R1: how many of this instance's canon-lift exports were
    /// bound with a compiled adapter module. Populated once at
    /// instantiate time; equals the number of `Local` bindings the
    /// R1 generator + host engine accepted end-to-end. Tests use this
    /// to assert the generator path is exercised for a given fixture
    /// without instrumenting bind_local_export directly.
    #[must_use]
    pub const fn adapter_generated_count(&self) -> usize {
        self.adapter_generated_count
    }

    /// M10 R1: cumulative count of [`Self::call_export`] invocations
    /// whose target export was a `Local` binding with a compiled
    /// adapter available. Bumped even though the call currently falls
    /// through to the interpreter — see the field docstring for the
    /// R1-vs-R2 semantics.
    #[must_use]
    pub const fn adapter_available_call_count(&self) -> usize {
        self.adapter_available_call_count
    }

    /// M10 R1: cumulative count of [`Self::call_export`] invocations
    /// that dispatched through the generated adapter path. Zero until
    /// the follow-up round wires import targets; kept in the API so
    /// downstream callers can pin the observability contract now.
    #[must_use]
    pub const fn adapter_used_count(&self) -> usize {
        self.adapter_used_count
    }

    /// M10 R3 (ADR-007): cumulative count of [`Self::call_export`]
    /// invocations where a compiled adapter existed AND the precompiled
    /// marshal plan short-circuited past the adapter frame. See the
    /// field docstring on [`Self::adapter_bypassed_by_plan_count`].
    ///
    /// For the R3 covered surface (scalar / record / tuple / enum /
    /// flags / own / borrow) this counter should equal
    /// [`Self::adapter_available_call_count`]; for memory-mode
    /// fallback or the plan-disabled bench mode, it stays zero and
    /// [`Self::adapter_used_count`] carries the traffic instead.
    #[must_use]
    pub const fn adapter_bypassed_by_plan_count(&self) -> usize {
        self.adapter_bypassed_by_plan_count
    }

    /// M7: the wire names of every component-level import that was
    /// satisfied at instantiate time, in wire order.
    #[must_use]
    pub fn satisfied_import_names(&self) -> Vec<&str> {
        self.import_satisfactions
            .iter()
            .map(|r| r.name.as_str())
            .collect()
    }

    /// Wall 2: for the named component-level import, return the
    /// [`HostProviderId`] the caller supplied via
    /// [`ImportedInstance::HostCallback`] — or `None` when the name
    /// is not declared, when it was satisfied via
    /// [`ImportedInstance::Instance`] instead, or when this
    /// [`RuntimeInstance`] was built through the no-imports
    /// [`Runtime::instantiate`] entry point.
    ///
    /// Consumed by hosts that own the provider id-space (e.g. the
    /// wasmcm-runtime-guest side that assigns per-provider handles)
    /// to trace a satisfied import back to their registration; tests
    /// use it to assert the callback flavour actually took hold
    /// without instrumenting the runtime's internal diary shape.
    #[must_use]
    pub fn satisfied_import_provider_id(&self, name: &str) -> Option<HostProviderId> {
        for row in &self.import_satisfactions {
            if row.name == name {
                if let ImportSource::HostCallback { provider_id, .. } = &row.source {
                    return Some(*provider_id);
                }
            }
        }
        None
    }

    /// Wall 2: look up the dispatcher closure the caller supplied for
    /// a [`ImportedInstance::HostCallback`]-satisfied import.
    ///
    /// Returns `None` when the name is not declared or was satisfied
    /// through [`ImportedInstance::Instance`] instead. Exposed so a
    /// canon-lower ⇒ callback dispatch path (deferred beyond Wall 2)
    /// can reach the closure by name at call time; tests exercise it
    /// directly to prove the Arc-clone made it into the diary.
    #[must_use]
    pub fn host_callback_dispatch(&self, name: &str) -> Option<HostCallbackDispatch> {
        for row in &self.import_satisfactions {
            if row.name == name {
                if let ImportSource::HostCallback { dispatch, .. } = &row.source {
                    return Some(alloc::sync::Arc::clone(dispatch));
                }
            }
        }
        None
    }

    /// Number of currently-live handles in the resource table backing
    /// the resource identified by `type_idx`.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] if `type_idx` does not
    /// name a component-defined resource type.
    pub fn resource_live_count(&self, type_idx: TypeIdx) -> Result<usize, RuntimeError> {
        let id = self.resources.resource_id(type_idx)?;
        let reg = self.resources.registry.lock();
        Ok(reg.live_count(id))
    }

    // ------------------------------------------------------------------
    // nm3 (F2 landing) — imported-resource-drop observer surface.
    //
    // The F2-era bridge in @wasmos/runtime-guest-bridge captures every
    // per-plugin `[resource-drop]<res>` fn the wasi-polyfill exposes
    // into a structured `dropDispatchers` map. The runtime's
    // canon-resource-drop trampoline
    // (`synthesize_resource_drop_trampoline`) never called back to the
    // host on a successful drop, so those dispatchers had nowhere to
    // fire from. This surface closes the loop:
    //
    //   1. Callers register an observer per (component-instance,
    //      resource type). The `Arc<dyn Fn(ResourceHandle)>` shape
    //      keeps the Rust-native API narrow; the FFI in
    //      `wasmcm-runtime-guest` wraps a callback-id from the host
    //      into that shape.
    //   2. Every future drop of a handle for that resource fires the
    //      observer with the reclaimed handle — after the drop
    //      succeeds, and with the shared-registry lock released so
    //      the observer can safely re-enter the runtime.
    //   3. Both the strict `Ok` arm and the Wall-15
    //      `SlotOutOfBounds` no-op arm are counted as "effective"
    //      drops (the guest is done with the handle). The rejection
    //      arms — StaleHandle / OutstandingBorrows / WrongOwner —
    //      trap on the drop itself; the observer never fires there.
    //
    // Observer lifetime: an observer replaced by a later
    // `set_imported_resource_drop_observer` call is dropped when the
    // last live reference (the map entry) is released. An observer's
    // panic will unwind the drop trampoline like any other trampoline
    // panic — best kept to fire-and-forget bridge notifications.
    // ------------------------------------------------------------------

    /// Register a `(handle)`-taking observer for drops of the
    /// resource identified by `type_idx`. Returns the previously-
    /// registered observer for the same resource, if any, so a
    /// caller stacking hooks can chain the prior observer manually.
    ///
    /// The observer fires from the canon-resource-drop trampoline
    /// after a successful drop (or the Wall-15 `SlotOutOfBounds`
    /// spec-defined no-op). It runs with the shared resource
    /// registry lock released, so an observer that inspects
    /// [`Self::resource_live_count`] or drops a different resource
    /// does not deadlock.
    ///
    /// This is the runtime-side half of the nm3 (F2 landing) closing
    /// the loop between the Rust drop trampoline and the JS-side
    /// `dropDispatchers` scaffold. Callers driving the runtime from a
    /// host FFI (`wasmcm-runtime-guest`) wrap a host-side callback id
    /// in an [`ImportedResourceDropObserver`] closure and pass it
    /// here; callers using this crate directly hand in any
    /// `Arc<dyn Fn(ResourceHandle) + Send + Sync>` they want.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] if `type_idx` does not
    /// name a resource type known to THIS instance.
    pub fn set_imported_resource_drop_observer(
        &self,
        type_idx: TypeIdx,
        cb: ImportedResourceDropObserver,
    ) -> Result<Option<ImportedResourceDropObserver>, RuntimeError> {
        let id = self.resources.resource_id(type_idx)?;
        Ok(self.set_imported_resource_drop_observer_by_id(id, cb))
    }

    /// Lower-level variant of [`Self::set_imported_resource_drop_observer`]
    /// keyed directly by [`ResourceId`]. Useful for callers that
    /// already resolved the resource identity (composition-time
    /// tooling; runtime-internal wiring).
    ///
    /// Returns the previously-registered observer for the same
    /// resource, if any.
    pub fn set_imported_resource_drop_observer_by_id(
        &self,
        id: ResourceId,
        cb: ImportedResourceDropObserver,
    ) -> Option<ImportedResourceDropObserver> {
        let mut map = self.resources.imported_drop_observers.lock();
        map.insert(id, cb)
    }

    /// Unregister any observer for the resource identified by
    /// `type_idx`. Returns the removed observer, if one was
    /// registered.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] if `type_idx` does not
    /// name a resource type known to THIS instance.
    pub fn remove_imported_resource_drop_observer(
        &self,
        type_idx: TypeIdx,
    ) -> Result<Option<ImportedResourceDropObserver>, RuntimeError> {
        let id = self.resources.resource_id(type_idx)?;
        Ok(self.remove_imported_resource_drop_observer_by_id(id))
    }

    /// [`ResourceId`]-keyed variant of
    /// [`Self::remove_imported_resource_drop_observer`].
    pub fn remove_imported_resource_drop_observer_by_id(
        &self,
        id: ResourceId,
    ) -> Option<ImportedResourceDropObserver> {
        let mut map = self.resources.imported_drop_observers.lock();
        map.remove(&id)
    }

    /// How many resources currently have a registered
    /// imported-resource-drop observer. Exposed for tests + audit;
    /// bumps monotonically as observers register and decrements as
    /// they unregister.
    #[must_use]
    pub fn imported_drop_observer_count(&self) -> usize {
        self.resources.imported_drop_observers.lock().len()
    }

    // ------------------------------------------------------------------
    // M12a — error-context host-facing surface.
    //
    // These three methods mirror `canon error-context.{new,debug-
    // message,drop}` at the host boundary.  They are the counterpart
    // to the guest-side trampolines synthesised by
    // `Runtime::synthesize_error_context_*_trampoline`; both routes
    // land on the same per-instance `ErrorContextTable` so host and
    // guest calls interleave over one identity space.
    // ------------------------------------------------------------------

    /// Register a fresh error-context handle whose debug-message
    /// payload is `msg`, returning the guest-visible handle.
    ///
    /// Handles are `u32` slot indices — the canon spec prescribes no
    /// generation-tracking for error-context, so a stale reuse is
    /// distinguishable only by the slot-vacant check inside
    /// [`Self::error_context_debug_message`] / [`Self::drop_error_context`].
    pub fn new_error_context(&mut self, msg: String) -> u32 {
        let mut reg = self.resources.registry.lock();
        reg.error_contexts.insert(Some(msg))
    }

    /// Read the debug-message payload for `handle`.  Returns an empty
    /// string if the slot exists but was minted by a canon-side
    /// `error-context.new` whose guest-memory payload lift is deferred
    /// to the M12a.2 follow-up.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::Unsupported`] with a "out of range" or "already
    /// dropped" detail if `handle` does not name a live slot.
    pub fn error_context_debug_message(&self, handle: u32) -> Result<String, RuntimeError> {
        let reg = self.resources.registry.lock();
        reg.error_contexts.debug_message(handle)
    }

    /// Drop the slot at `handle`, releasing its payload and enqueuing
    /// the index for later reuse.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::Unsupported`] on an out-of-range or
    /// already-dropped handle.
    pub fn drop_error_context(&mut self, handle: u32) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.error_contexts.drop_handle(handle)
    }

    /// Number of currently-live error-context handles.  Used by the
    /// M12a smoke tests to assert insert / drop round-trip
    /// arithmetic.
    #[must_use]
    pub fn error_context_live_count(&self) -> usize {
        let reg = self.resources.registry.lock();
        reg.error_contexts.live_count()
    }

    // ---------------------------------------------------------------
    // M12b — Futures tier A: public host API
    //
    // The resolve-then-read invariant is the tier-A entry point: the
    // host mints a pair of handles via [`Self::future_new_pair`],
    // resolves the payload via [`Self::future_resolve`], then the
    // guest reads (or, in tier A where guest-side reads trap on the
    // memory copy, the host takes via [`Self::future_take_ready`]).
    // [`Self::future_drop_reader`] / [`Self::future_drop_writer`]
    // release the ends. [`Self::future_live_count`] introspects the
    // handle table for tests + observability.
    // ---------------------------------------------------------------

    /// Allocate a fresh `future<T>` slot and return the packed
    /// `(readable, writable)` [`FutureHandle`] pair. `ty` is
    /// captured verbatim on the slot; tier A does not validate that
    /// it names a resolved `future<_>` type — the trampoline arms
    /// treat the ty as opaque metadata.
    #[must_use]
    pub fn future_new_pair(&mut self, ty: TypeIdx) -> (FutureHandle, FutureHandle) {
        let mut reg = self.resources.registry.lock();
        let (r, w) = reg.futures.allocate(ty);
        (FutureHandle::new(r), FutureHandle::new(w))
    }

    /// Land a `future.write` from the host side: install `value` on
    /// the slot referenced by `writer`. Tier A is single-shot; a
    /// second call on the same slot returns
    /// [`RuntimeError::Unsupported`] with an `AlreadyResolved`
    /// diagnostic.
    ///
    /// **M12e-beta.2 wake-side subscription.** On success, every
    /// waitable-set the reader end of this future is joined to is
    /// notified via the [`WakeSink`] attached with
    /// [`Self::set_wake_sink`]. A guest fiber parked on
    /// `waitable-set.wait` for such a set is auto-woken; the caller
    /// no longer has to invoke `AsyncScheduler::signal_set_ready`
    /// separately.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    /// - Already-resolved slot → `Unsupported(AlreadyResolved)`.
    pub fn future_resolve(
        &mut self,
        writer: FutureHandle,
        value: ComponentValue,
    ) -> Result<(), RuntimeError> {
        // Compute the reader-end handle from the writer bits so we can
        // look up sets subscribed via `waitable.join(reader, set)`.
        // FutureTable packs low-bit=is_writer; readable = writer & !1.
        let reader_handle = writer.as_u32() & !1;
        let subscribed_sets = {
            let mut reg = self.resources.registry.lock();
            reg.futures
                .write(writer.as_u32(), value)
                .map_err(|e| RuntimeError::Unsupported(alloc::format!("future_resolve: {e}")))?;
            reg.waitable_sets.sets_for(reader_handle)
        };
        self.fire_wake_on_sets(&subscribed_sets, waitable_event::FUTURE_READ as u32, reader_handle);
        Ok(())
    }

    /// M12e-beta.2: attach a wake sink to this instance. The closure
    /// is invoked whenever a future / stream / subtask state change
    /// should wake a subscribing waitable-set. Callers wire it to
    /// [`AsyncScheduler::signal_set_ready`] via an
    /// `Arc<Mutex<AsyncScheduler>>`; see the module doc for the
    /// canonical setup.
    ///
    /// Replaces any previously-attached sink. Pass `None` to detach.
    pub fn set_wake_sink(&mut self, sink: Option<WakeSink>) {
        self.wake_sink = sink;
    }

    /// M12e-beta.2: resolved `opts.callback` handle for the given
    /// export, if the canon lift bound it. `None` when the export
    /// doesn't exist, isn't a Local canon lift, or declared no
    /// callback opt.
    ///
    /// Callers that want the CM `opts.callback = Some(cb)` semantics
    /// invoke the returned handle via [`HostEngine::call`] with the
    /// CM-spec-defined `[event: i32, waitable: i32, payload: i32]`
    /// arg tuple after the lift's task completes. A scheduler-aware
    /// embedder wires this to
    /// [`AsyncScheduler::spawn_with_callback`]'s on-complete closure
    /// so the callback fires automatically on task return.
    ///
    /// Beta.2 does not automate the invocation from inside the
    /// runtime — the callback-surface closure has no engine handle,
    /// so the runtime cannot fire the callback itself. The
    /// scheduler-attached-embedder pattern (see the beta.2 tests)
    /// closes this by locking the scheduler mutex from the on-
    /// complete callback and calling `engine.call` with the handle
    /// this API returns.
    #[must_use]
    pub fn lift_callback_handle(&self, export_name: &str) -> Option<FuncHandle> {
        let binding = self.exports.get(export_name)?;
        if let ExportBindingKind::Local(l) = &binding.kind {
            l.canon_opts.callback
        } else {
            None
        }
    }

    /// M12e-beta.2 internal: fire the wake sink on every set in
    /// `sets` (host-side path — out-of-fiber). When called from
    /// inside a scheduler-managed fiber, use
    /// [`crate::scheduler::sched::signal_set`] instead so the wake
    /// suspends into the scheduler naturally.
    fn fire_wake_on_sets(&self, sets: &[u32], ordinal: u32, payload: u32) {
        if sets.is_empty() {
            return;
        }
        // Prefer the in-fiber path when the calling stack is inside a
        // scheduler-managed fiber. This is critical for correctness:
        // an in-fiber caller cannot lock the scheduler mutex (the
        // outer `sched.run_until_idle()` is holding it), so the sink
        // closure would deadlock.
        #[cfg(feature = "scheduler-fiber")]
        if crate::scheduler::sched::in_fiber() {
            for set in sets {
                let _ = crate::scheduler::sched::signal_set(*set, ordinal, payload);
            }
            return;
        }
        // M12e-alpha: enqueue on the per-instance wake queue so a
        // call_export_async_core loop that hits CALLBACK_CODE_WAIT on
        // this set can drain the wake locally. Non-exclusive with the
        // external wake_sink — a smart embedder may have both, and
        // both should observe the wake.
        {
            let mut q = self.wake_queue.lock();
            for set in sets {
                q.entry(*set)
                    .or_default()
                    .push_back((ordinal, payload, 0));
            }
        }
        if let Some(sink) = &self.wake_sink {
            for set in sets {
                sink(*set, ordinal, payload);
            }
        }
    }

    /// M12e-alpha: pop the oldest queued wake for `set_handle`, or
    /// `None` if no wake is ready. Returned tuple is
    /// `(ordinal, waitable_handle, code)` matching the guest's
    /// `callback(event0, event1, event2)` signature — `code` is 0 at
    /// this tier because `fire_wake_on_sets` doesn't carry a return-
    /// code (guests that need it will re-issue the read after wake).
    fn drain_wake_for_set(&self, set_handle: u32) -> Option<(u32, u32, u32)> {
        let mut q = self.wake_queue.lock();
        let entry = q.get_mut(&set_handle)?;
        let out = entry.pop_front();
        if entry.is_empty() {
            q.remove(&set_handle);
        }
        out
    }

    /// Land a `future.read` from the host side: consume the slot's
    /// resolved value. Tier A "resolve-then-read invariant" — a
    /// slot that has not been resolved traps with
    /// `Unsupported(ReadPending)`.
    ///
    /// Consumes the payload — a second call on the same slot
    /// returns `Unsupported(AlreadyConsumed)`.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    /// - Pending slot → `Unsupported(ReadPending)`.
    /// - Already-consumed slot → `Unsupported(AlreadyConsumed)`.
    pub fn future_take_ready(
        &mut self,
        reader: FutureHandle,
    ) -> Result<ComponentValue, RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.futures
            .read(reader.as_u32())
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("future_take_ready: {e}")))
    }

    /// Release the readable end of a future slot. When both ends
    /// have dropped, the slot itself is retired (grow-only table —
    /// the ordinal stays allocated so a leaked handle trips
    /// `StaleHandle` cleanly rather than aliasing).
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    pub fn future_drop_reader(
        &mut self,
        reader: FutureHandle,
    ) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.futures
            .drop_end(reader.as_u32(), true)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("future_drop_reader: {e}")))
    }

    /// Release the writable end of a future slot. Symmetric to
    /// [`Self::future_drop_reader`].
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    pub fn future_drop_writer(
        &mut self,
        writer: FutureHandle,
    ) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.futures
            .drop_end(writer.as_u32(), false)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("future_drop_writer: {e}")))
    }

    /// Number of currently-live future slots (a slot is "live" until
    /// both ends have dropped). Exposed for tests + observability.
    #[must_use]
    pub fn future_live_count(&self) -> usize {
        let reg = self.resources.registry.lock();
        reg.futures.live_count()
    }

    // ---------------------------------------------------------------
    // M12e-alpha — Waitable-set: public host API.
    //
    // Mirrors the M12b futures shape: thin lock+delegate wrappers
    // over [`WaitableSetTable`]. `waitable_set_wait` returns
    // `RuntimeError::Unsupported` unconditionally in alpha — the
    // scheduler M12e-beta lands is the unblock. See
    // `docs/m12e-scheduler-design.md` for the full alpha/beta split.
    //
    // These wrappers exist primarily for tests + observability; a
    // production embedder that wants to exercise the state-only
    // primitives from the host side (rather than via a guest core
    // module's canon imports) uses them directly.
    // ---------------------------------------------------------------

    /// Allocate a fresh waitable set. Returns its opaque host-side
    /// handle.
    #[must_use]
    pub fn waitable_set_new(&mut self) -> WaitableSetHandle {
        let mut reg = self.resources.registry.lock();
        WaitableSetHandle::new(reg.waitable_sets.allocate())
    }

    /// Push a `waitable` handle onto the set at `set`. Alpha:
    /// state-only push; the waitable u32 is opaque to alpha (beta
    /// will need a `WaitableKind` tag so wake events can route).
    ///
    /// # Errors
    /// - Stale set handle → `Unsupported(JoinOnStaleSet)`.
    pub fn waitable_set_join(
        &mut self,
        set: WaitableSetHandle,
        waitable: u32,
    ) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.waitable_sets
            .join(set.as_u32(), waitable)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("waitable_set_join: {e}")))
    }

    /// Non-blocking poll. Alpha returns `Ok(None)` unconditionally
    /// for a live set (no wake-side wired). Beta returns
    /// `Ok(Some((ordinal, payload)))` when a joined waitable is
    /// Ready.
    ///
    /// # Errors
    /// - Stale set handle → `Unsupported(StaleHandle)`.
    pub fn waitable_set_poll(
        &self,
        set: WaitableSetHandle,
    ) -> Result<Option<(u32, u32)>, RuntimeError> {
        let reg = self.resources.registry.lock();
        reg.waitable_sets
            .poll(set.as_u32())
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("waitable_set_poll: {e}")))
    }

    /// Blocking wait.
    ///
    /// - **M12e-beta.1 in-fiber**: when called from inside a fiber
    ///   managed by [`crate::scheduler::AsyncScheduler`] this
    ///   suspends the fiber into the scheduler's park queue for
    ///   `set` and resumes with the `(ordinal, payload)` of the
    ///   event that fired.
    /// - **Out-of-fiber**: traps with a
    ///   `WaitRequiresScheduler` diagnostic — the alpha
    ///   refuse-to-degrade contract for guests that reach `wait`
    ///   without a scheduler on the stack.
    ///
    /// # Errors
    /// - `Unsupported(StaleHandle)` for a released set handle.
    /// - `Unsupported(WaitRequiresScheduler)` when no scheduler is
    ///   on the stack.
    pub fn waitable_set_wait(
        &self,
        set: WaitableSetHandle,
    ) -> Result<(u32, u32), RuntimeError> {
        // Handle validation first so a stale handle surfaces its own
        // crisp diagnostic regardless of scheduler context.
        {
            let reg = self.resources.registry.lock();
            if !reg.waitable_sets.is_live(set.as_u32()) {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "waitable_set_wait: {}",
                    WaitableSetError::StaleHandle { raw: set.as_u32() }
                )));
            }
        }
        #[cfg(feature = "scheduler-fiber")]
        if crate::scheduler::sched::in_fiber() {
            return crate::scheduler::sched::wait_on_set(set.as_u32()).map_err(|e| {
                RuntimeError::Unsupported(alloc::format!("waitable_set_wait: {e}"))
            });
        }
        Err(RuntimeError::Unsupported(alloc::format!(
            "waitable_set_wait: {}",
            WaitableSetError::WaitRequiresScheduler
        )))
    }

    /// Drop a waitable set. Alpha refuses non-empty sets.
    ///
    /// # Errors
    /// - Stale set handle → `Unsupported(StaleHandle)`.
    /// - Non-empty set → `Unsupported(DropNonEmpty)`.
    pub fn waitable_set_drop(
        &mut self,
        set: WaitableSetHandle,
    ) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.waitable_sets
            .drop_set(set.as_u32())
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("waitable_set_drop: {e}")))
    }

    /// Number of currently-live waitable sets on this instance.
    /// Exposed for tests + observability.
    #[must_use]
    pub fn waitable_set_live_count(&self) -> usize {
        let reg = self.resources.registry.lock();
        reg.waitable_sets.live_count()
    }

    /// Number of waitables currently joined to `set`. Exposed for
    /// tests.
    ///
    /// # Errors
    /// - Stale set handle → `Unsupported(StaleHandle)`.
    pub fn waitable_set_joined_count(
        &self,
        set: WaitableSetHandle,
    ) -> Result<usize, RuntimeError> {
        let reg = self.resources.registry.lock();
        reg.waitable_sets
            .joined_count(set.as_u32())
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("waitable_set_joined_count: {e}")))
    }

    // ---------------------------------------------------------------
    // M12d — Streams tier A: public host API
    //
    // Tier A's payload path is host-driven: the host mints a pair of
    // handles via [`Self::stream_new_pair`] (default capacity) or
    // [`Self::stream_new_pair_with_capacity`], pushes items via
    // [`Self::stream_write_host`], drops the writable end via
    // [`Self::stream_drop_writer`] to signal end-of-stream, and drains
    // via [`Self::stream_read_host`] until the reader observes the
    // CLOSED status. Guest-side trampolines can observe status words
    // (CLOSED / BLOCKED) but tier A cannot lift/lower payload into
    // guest memory — see the per-op trampoline notes.
    // ---------------------------------------------------------------

    /// Allocate a fresh `stream<T>` slot with the default ring-
    /// buffer capacity and return the packed `(readable, writable)`
    /// [`StreamHandle`] pair.
    #[must_use]
    pub fn stream_new_pair(&mut self, ty: TypeIdx) -> (StreamHandle, StreamHandle) {
        let mut reg = self.resources.registry.lock();
        let (r, w) = reg.streams.allocate(ty);
        (StreamHandle::new(r), StreamHandle::new(w))
    }

    /// Same as [`Self::stream_new_pair`] but with an explicit ring-
    /// buffer capacity — tests use this to make back-pressure
    /// observable at small item counts.
    #[must_use]
    pub fn stream_new_pair_with_capacity(
        &mut self,
        ty: TypeIdx,
        capacity: usize,
    ) -> (StreamHandle, StreamHandle) {
        let mut reg = self.resources.registry.lock();
        let (r, w) = reg.streams.allocate_with_capacity(ty, capacity);
        (StreamHandle::new(r), StreamHandle::new(w))
    }

    /// Host-driven push into the ring buffer. Returns the number of
    /// items actually accepted — a short count means the buffer
    /// filled mid-push and the caller has back-pressure information
    /// equivalent to the `{count, status}` word.
    ///
    /// **M12e-beta.2 wake-side subscription.** On success (accepted > 0),
    /// every waitable-set the reader end of this stream is joined to
    /// is notified via the [`WakeSink`] — a guest fiber parked on
    /// `waitable-set.wait` for such a set auto-wakes.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | WrongEnd)`.
    /// - Writer already dropped → `Unsupported(WriterDropped)`.
    pub fn stream_write_host(
        &mut self,
        writer: StreamHandle,
        items: impl IntoIterator<Item = ComponentValue>,
    ) -> Result<usize, RuntimeError> {
        let reader_handle = writer.as_u32() & !1;
        let (accepted, subscribed_sets) = {
            let mut reg = self.resources.registry.lock();
            let accepted = reg
                .streams
                .push(writer.as_u32(), items)
                .map_err(|e| RuntimeError::Unsupported(alloc::format!("stream_write_host: {e}")))?;
            let sets = if accepted > 0 {
                reg.waitable_sets.sets_for(reader_handle)
            } else {
                Vec::new()
            };
            (accepted, sets)
        };
        self.fire_wake_on_sets(&subscribed_sets, waitable_event::STREAM_READ as u32, reader_handle);
        Ok(accepted)
    }

    /// Host-driven drain from the ring buffer. Pops up to `max`
    /// items off the front (FIFO). Returns an empty vec when the
    /// buffer is drained; callers who want to distinguish "empty and
    /// writer-alive" from "empty and closed" consult
    /// [`Self::stream_is_closed`] after a short drain.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | WrongEnd)`.
    /// - Reader already dropped → `Unsupported(ReaderDropped)`.
    pub fn stream_read_host(
        &mut self,
        reader: StreamHandle,
        max: usize,
    ) -> Result<Vec<ComponentValue>, RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.streams
            .pop(reader.as_u32(), max)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("stream_read_host: {e}")))
    }

    /// Release the readable end of a stream slot. When both ends
    /// have dropped the slot itself is retired (grow-only table —
    /// the ordinal stays allocated).
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    pub fn stream_drop_reader(
        &mut self,
        reader: StreamHandle,
    ) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.streams
            .drop_end(reader.as_u32(), true)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("stream_drop_reader: {e}")))
    }

    /// Release the writable end of a stream slot. Symmetric to
    /// [`Self::stream_drop_reader`]; a subsequent
    /// [`Self::stream_read_host`] drains what remains and then a
    /// [`Self::stream_is_closed`] check on the reader returns `true`.
    ///
    /// **M12e-beta.2 wake-side subscription.** Dropping the writer
    /// is an observable state change for readers (they will next see
    /// CLOSED once the buffer drains), so this fires the wake sink
    /// on every subscribing set. Guests parked on
    /// `waitable-set.wait` for such a set wake so they can observe
    /// the close.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    pub fn stream_drop_writer(
        &mut self,
        writer: StreamHandle,
    ) -> Result<(), RuntimeError> {
        let reader_handle = writer.as_u32() & !1;
        let subscribed_sets = {
            let mut reg = self.resources.registry.lock();
            reg.streams
                .drop_end(writer.as_u32(), false)
                .map_err(|e| RuntimeError::Unsupported(alloc::format!("stream_drop_writer: {e}")))?;
            reg.waitable_sets.sets_for(reader_handle)
        };
        self.fire_wake_on_sets(&subscribed_sets, waitable_event::STREAM_READ as u32, reader_handle);
        Ok(())
    }

    /// Whether the reader on `reader` will see CLOSED on the next
    /// guest-side `stream.read` — i.e. the buffer is empty AND the
    /// writable end has dropped. `false` for a stale handle so
    /// callers who want a strict "is-alive" check should combine
    /// with [`Self::stream_live_count`].
    #[must_use]
    pub fn stream_is_closed(&self, reader: StreamHandle) -> bool {
        let reg = self.resources.registry.lock();
        let (slot_idx, _) = StreamTable::unpack(reader.as_u32());
        reg.streams
            .slots
            .get(slot_idx)
            .and_then(Option::as_ref)
            .is_some_and(|s| !s.writer_alive && s.buffer.is_empty())
    }

    /// Number of items currently buffered for the given handle's
    /// slot — the exact count a `stream.read` would drain if the
    /// tier-A guest-memory copy were wired.
    #[must_use]
    pub fn stream_buffered_count(&self, handle: StreamHandle) -> usize {
        let reg = self.resources.registry.lock();
        reg.streams.buffered_count(handle.as_u32())
    }

    /// Number of currently-live stream slots (a slot is "live" until
    /// both ends have dropped). Exposed for tests + observability.
    #[must_use]
    pub fn stream_live_count(&self) -> usize {
        let reg = self.resources.registry.lock();
        reg.streams.live_count()
    }

    // ---------------------------------------------------------------
    // M12c — Async-task minimal: public host API
    //
    // Mirrors the five concrete async-task canon arms at the host
    // boundary.  `task.return` is one-way — the guest-side trampoline
    // captures the value into `AsyncTaskTable.return_value`; the host
    // observes it via [`Self::take_task_return`].  `context.{get,set}`
    // and `backpressure.{inc,dec}` are direct read/write access to
    // the same fields the guest-side trampolines mutate, so a host
    // that wants to pre-seed context slots (or observe backpressure
    // hints) sees the identical state.
    //
    // Single-task mode: no scheduler, no TaskId space; one implicit
    // task per instance.  A tier-B rework will thread per-TaskId
    // shape without changing this surface for callers who stay in
    // the single-task subset.
    // ---------------------------------------------------------------

    /// Read the current backpressure counter.  Guest-observable via
    /// `canon backpressure.inc` / `canon backpressure.dec`; the host
    /// consults it to gate its own scheduling decisions (a smart
    /// embedder can throttle callers when the counter climbs).
    #[must_use]
    pub fn backpressure_count(&self) -> u32 {
        self.async_task.lock().backpressure_count()
    }

    /// Read a task-local context slot's raw `u64` payload.  Unset
    /// slots read back as zero (CM spec's zero-init contract).
    /// Callers that store an i32 should narrow the return via the
    /// low 32 bits; i64 fits directly.
    #[must_use]
    pub fn context_get(&self, slot: u32) -> u64 {
        self.async_task.lock().get_context(slot)
    }

    /// Write a task-local context slot.  Grows the per-instance
    /// context array on demand.  Callers storing an i32 should
    /// widen with `u64::from(u32)`.
    pub fn context_set(&mut self, slot: u32, value: u64) {
        self.async_task.lock().set_context(slot, value);
    }

    /// Consume the value captured by the most recent `task.return`
    /// this instance saw, clearing the "completed" flag so the next
    /// task can capture cleanly.  Returns `None` if no
    /// `task.return` has fired since the last take.
    ///
    /// This is the M12c host-side counterpart to the guest-side
    /// `canon task.return` trampoline.  A host that instantiates a
    /// component whose lift declares `opts.always_task_return = true`
    /// invokes the lift as usual (via [`Self::call_export`]) and
    /// then reaches for the captured value here — the wasm-side
    /// return of a `task.return`-flavoured lift is always empty.
    #[must_use]
    pub fn take_task_return(&mut self) -> Option<ComponentValue> {
        self.async_task.lock().take_return_value()
    }

    /// Whether the current implicit task has fired `task.return` and
    /// its value is still queued (not yet observed by
    /// [`Self::take_task_return`]).
    #[must_use]
    pub fn task_return_completed(&self) -> bool {
        self.async_task.lock().task_return_completed()
    }

    /// Drop an owning handle in the resource table backing the
    /// resource identified by `type_idx`, returning the rep value the
    /// handle had at drop time.
    ///
    /// SPEC NOTE: `CanonicalABI.md` §canon `resource.drop` — this is
    /// the host-driven form. A future round wires the guest-side
    /// counterpart (guest imports `canon resource.drop` as a core
    /// func); the observable resource-table behaviour is identical.
    ///
    /// # Semantics (M6 cross-component extension)
    ///
    /// 1. Ownership check: the handle's `owning_instance` must equal
    ///    `self.owner`. A drop routed at a different instance from
    ///    the one that minted the handle surfaces as
    ///    [`ResourceError::WrongOwner`] BEFORE any dtor fires.
    /// 2. Borrow-scope check: if the entry's `num_lends` is still
    ///    positive the drop is rejected with
    ///    [`ResourceError::OutstandingBorrows`]; the dtor does NOT
    ///    fire — reclaiming a borrowed resource would violate the
    ///    borrow scope.
    /// 3. Dtor invocation: if the resource type declares a
    ///    `(dtor F)`, `F` is invoked as a core call with the entry's
    ///    rep BEFORE the slot is reclaimed. This matches
    ///    `CanonicalABI.md` §canon `resource.drop` — the guest gets
    ///    a chance to release backing state while the rep is still
    ///    live in the table's bookkeeping. If the dtor itself traps,
    ///    the slot is NOT reclaimed and the failure surfaces to the
    ///    caller — a rerun of `drop_resource` can retry once the
    ///    trap condition is resolved.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] on a bad typeidx,
    /// [`RuntimeError::Resource`] wrapping the concrete
    /// [`ResourceError`] arm for stale / forged / wrong-owner /
    /// borrow-locked handles, [`RuntimeError::Engine`] if the
    /// dtor call itself fails.
    pub fn drop_resource(
        &mut self,
        engine: &mut impl HostEngine,
        type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        // Ownership + liveness + borrow-scope gate first so a
        // wrong-owner, stale, or borrow-locked access never reaches
        // the dtor path — the dtor's side-effects must not fire on
        // a rejected drop.
        let caller = self.owner;
        // Session-14: resolve TypeIdx via THIS instance's own map
        // before touching the shared registry.
        let id = self.resources.resource_id(type_idx)?;
        let (rep, dtor) = {
            let mut reg = self.resources.registry.lock();
            let table = reg
                .tables
                .get_mut(&id)
                .ok_or(RuntimeError::UnknownResourceId { id })?;
            let entry_owner = table.owning_instance_of(handle)?;
            if entry_owner != caller {
                let (slot, _) = wasmcm_resources::unpack_handle(handle);
                return Err(RuntimeError::Resource(ResourceError::WrongOwner {
                    slot,
                    minter: entry_owner.as_u32(),
                    caller: caller.as_u32(),
                }));
            }
            let entry = table.entry_mut(handle)?;
            if entry.num_lends > 0 {
                let (slot, _) = wasmcm_resources::unpack_handle(handle);
                return Err(RuntimeError::Resource(ResourceError::OutstandingBorrows {
                    slot,
                    lends: entry.num_lends,
                }));
            }
            let rep = entry.rep_value;
            let dtor = self.resource_dtors.get(&id).copied();
            (rep, dtor)
        };
        if let Some(dtor_handle) = dtor {
            // Dtor takes the rep as a single i32 arg per the CM spec
            // (`resourcetype = valtype core:funcidx?` — the funcidx
            // must have signature `[rep] -> []` at validate time).
            // Fire the dtor with the shared-registry lock RELEASED so
            // a dtor body that itself invokes a resource-canon
            // trampoline (which locks the same registry) doesn't
            // deadlock.
            #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
            let arg = Value::I32((rep as u32) as i32);
            let _ = engine.call(dtor_handle, &[arg])?;
        }
        let out = {
            let mut reg = self.resources.registry.lock();
            reg.drop_own(id, handle)?
        };
        // nm3 (F2 landing): mirror the trampoline's observer fire on
        // the host-driven drop path so a caller that drives drops via
        // this API (rather than via a guest-issued `canon
        // resource.drop`) still gets the drop notification. Kept
        // symmetric with `synthesize_resource_drop_trampoline`'s fire
        // block — same two-phase lock discipline, same fire-and-
        // forget semantics.
        let observer = self
            .resources
            .imported_drop_observers
            .try_lock()
            .and_then(|map| map.get(&id).cloned());
        if let Some(cb) = observer {
            cb(handle);
        }
        Ok(out)
    }

    /// M6 cross-component: begin a borrow lease on a handle this
    /// instance owns. Bumps the entry's `num_lends` counter and
    /// returns the rep the receiving instance would see across the
    /// wire.
    ///
    /// SPEC NOTE: `CanonicalABI.md` §canon `resource.rep` /
    /// §Handle Tables — a `borrow<T>` handed to another instance
    /// keeps the owner's table entry pinned until the lease ends.
    /// `RuntimeInstance::drop_resource` refuses to reclaim while a
    /// lease is outstanding.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] on a bad typeidx,
    /// [`RuntimeError::Resource`] wrapping [`ResourceError::WrongOwner`]
    /// if this instance is not the one that minted `handle`, or
    /// [`ResourceError::StaleHandle`] on a stale generation.
    pub fn begin_borrow(
        &mut self,
        type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        // Session-14: resolve via THIS instance's own map.
        let id = self.resources.resource_id(type_idx)?;
        let mut reg = self.resources.registry.lock();
        reg.begin_borrow(id, handle)
    }

    /// M6 cross-component: release a borrow lease taken out via
    /// [`Self::begin_borrow`]. Decrements `num_lends`; if the
    /// counter is already zero the call is rejected with
    /// [`ResourceError::BorrowUnderflow`].
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] on a bad typeidx,
    /// [`RuntimeError::Resource`] on stale / forged / underflowed
    /// leases.
    pub fn end_borrow(
        &mut self,
        type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<(), RuntimeError> {
        // Session-14: resolve via THIS instance's own map.
        let id = self.resources.resource_id(type_idx)?;
        let mut reg = self.resources.registry.lock();
        reg.end_borrow(id, handle)
    }

    /// M6 cross-component: transfer an `own<T>` handle from this
    /// instance to `other`.
    ///
    /// Semantically models what happens on the wire when instance A
    /// canon-lowers an `own<T>` into a call on instance B: A's
    /// handle is consumed, B mints a fresh handle from the same
    /// underlying rep, and any subsequent access to A's handle
    /// fails with [`ResourceError::StaleHandle`]. B's fresh handle
    /// carries B's [`InstanceOwner`], so a drop on A after transfer
    /// surfaces as [`ResourceError::WrongOwner`] (in fact the
    /// generation-bump on A's slot means it fails with
    /// [`ResourceError::StaleHandle`] first — the handle no longer
    /// resolves).
    ///
    /// The receiving instance MUST have a table for the same
    /// [`ResourceId`]. In the M6 cross-instance slice this
    /// invariant holds when the two instances share a resource
    /// type via component-level imports/exports; the runtime
    /// enforces it by looking up the resource identity on the
    /// target and returning [`RuntimeError::UnknownResourceType`]
    /// on mismatch.
    ///
    /// # Errors
    ///
    /// - [`RuntimeError::UnknownResourceType`] if either side does
    ///   not know about the resource identity.
    /// - [`RuntimeError::Resource`] wrapping
    ///   [`ResourceError::WrongOwner`] if `handle` was not minted
    ///   by `self`, or [`ResourceError::OutstandingBorrows`] if
    ///   the handle still has live borrows (transferring while
    ///   borrowed would strand the borrows).
    pub fn transfer_own_to(
        &mut self,
        other: &mut RuntimeInstance,
        type_idx: TypeIdx,
        other_type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<ResourceHandle, RuntimeError> {
        // Consume the source handle via the ownership-checked drop.
        // This also refuses on outstanding borrows — a transferred
        // handle cannot leave live borrows behind on the sender.
        //
        // Session-14: resolve both TypeIdxes via each instance's own
        // map. The identity check below still compares
        // `src_id == dst_id`, which is exactly the invariant that
        // both instances (regardless of composition) name the same
        // underlying resource type.
        let src_id = self.resources.resource_id(type_idx)?;
        let rep = {
            let mut src_reg = self.resources.registry.lock();
            src_reg.drop_own(src_id, handle)?
        };
        // Cross-instance identity check must run against the
        // destination's registry to catch the case where `other`
        // knows the same `TypeIdx` under a different `ResourceId`
        // (or does not know it at all).
        let dst_id = other.resources.resource_id(other_type_idx)?;
        let dst_handle = {
            let mut dst_reg = other.resources.registry.lock();
            if src_id != dst_id {
                return Err(RuntimeError::UnknownResourceType {
                    type_idx: other_type_idx,
                });
            }
            // Mint a fresh handle in the destination table. The new
            // handle carries `other`'s owner (per
            // `ResourceTable::new_own`) so a subsequent drop by
            // `self` would fail WrongOwner even if the caller kept
            // a reference-typed copy.
            dst_reg.new_own(dst_id, rep)?
        };
        Ok(dst_handle)
    }

    /// Look up the rep value the handle currently maps to in the
    /// resource table backing `type_idx`. Exposed so tests can check
    /// the runtime's view without going through a canon lift.
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::drop_resource`]; stale / forged handles
    /// return [`RuntimeError::Resource`].
    pub fn resource_rep(
        &self,
        type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        // Session-14: resolve via THIS instance's own map.
        let id = self.resources.resource_id(type_idx)?;
        let reg = self.resources.registry.lock();
        reg.rep(id, handle)
    }

    /// Call a scalar-signatured component-model export by name.
    ///
    /// Kept as a shim over [`Self::call_export`] so M3 callers do not
    /// have to change. Rejects non-scalar signatures up front with an
    /// [`RuntimeError::Unsupported`] naming the offending arm — this
    /// preserves the M3 diagnostic surface for callers that
    /// specifically wanted "scalar-only or nothing".
    ///
    /// # Errors
    ///
    /// See [`Self::call_export`].
    pub fn call_scalar_export(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, RuntimeError> {
        // Look up the binding once so we can surface the scalar-only
        // diagnostic without going through the general marshaller.
        let binding = self
            .exports
            .get(name)
            .ok_or_else(|| RuntimeError::MissingExport(name.into()))?;
        // Only the `Local` flavour caches a `signature` for the M3
        // scalar-only diagnostic; a `Delegate` binding forwards to a
        // nested instance whose own `call_scalar_export` (if any) is
        // what enforces the shape check.
        match &binding.kind {
            ExportBindingKind::Local(local) => {
                for slot in &local.signature.params {
                    if let ParamSlot::NonScalar { kind } = slot {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "export '{name}' has a non-scalar param ({kind}); \
                             scalar-only path used"
                        )));
                    }
                }
                if let ResultSlot::NonScalar { kind } = &local.signature.result {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "export '{name}' has a non-scalar result ({kind}); \
                         scalar-only path used"
                    )));
                }
            }
            ExportBindingKind::Delegate(_)
            | ExportBindingKind::Instance(_)
            | ExportBindingKind::ImportedFunc(_) => {
                // Delegate, Instance-typed, and ImportedFunc bindings
                // surface as Unsupported from `call_export_core` on the
                // scalar-only path; the shim just forwards.
            }
        }
        self.call_export(engine, name, args)
    }

    /// Call a component-model export by name.
    ///
    /// General M4 entry point. Handles every value type in the M4
    /// scope: scalars, string, list, record, tuple, flags, enum.
    /// Aggregate variants outside the scope (variant / option /
    /// result / resources) surface as [`RuntimeError::Unsupported`].
    ///
    /// # Flow
    ///
    /// 1. Look up the cached internal export binding.
    /// 2. Verify param count matches the func's declared arity.
    /// 3. Compute the func's flat-param sequence; decide flat vs
    ///    memory mode via [`flat_or_memory_params`].
    /// 4. Lower each arg — recursing into aggregate arms and
    ///    stashing string / list payloads into guest memory via the
    ///    canon-opt `realloc`.
    /// 5. Call the core func through [`HostEngine::call`].
    /// 6. Decide flat vs memory mode for results; lift each result
    ///    accordingly.
    /// 7. If a `post-return` opt was declared, invoke it inline.
    ///    Manual-mode callers who want to observe post-return
    ///    ordering separately can use
    ///    [`Self::call_export_no_auto_post_return`] +
    ///    [`Self::consume_result_and_post_return`].
    ///
    /// # Errors
    ///
    /// [`RuntimeError::MissingExport`] on unknown export;
    /// [`RuntimeError::Unsupported`] for out-of-M4 types /
    /// arity mismatches; [`RuntimeError::Canonical`] on marshalling
    /// failures; [`RuntimeError::Engine`] on adapter failures;
    /// [`RuntimeError::PostReturnDebtViolation`] if a prior
    /// [`Self::call_export_no_auto_post_return`] left debt outstanding
    /// (the manual mode's post-return must fire before another call
    /// begins).
    pub fn call_export(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, RuntimeError> {
        // ADR-015 INV-1 (Gap A + Gap C): register this instance as
        // "currently entered" on the runtime-scoped MAY_ENTER guard
        // for the whole duration of the call, including any nested
        // delegate re-routing. A HostCallback fired from inside the
        // guest that tries to re-enter this instance sees the owner
        // in the set and gets `ReentryIntoInstance{ SameInstance }`;
        // an outer→nested→callback-into-outer sequence sees the outer
        // owner already there and gets `CrossInstanceNesting`.
        //
        // D-009 (elena-wasm): a `cancel-*` prefixed export is
        // classified as [`PreemptClass::Preempt`] and bypasses the
        // guard even when this owner is already active, so a
        // `cancel-command` reentry can reach the still-executing
        // outer `command()`'s instance. The bypass is recorded on
        // the guard's audit counter (surfaced by
        // [`Self::preempt_bypass_count`]).
        //
        // The RAII ticket releases on scope exit so `?` propagation
        // still tears down. See `crate::reentrancy` for the guard
        // contract and audit §6 Gap A/C for the rules cited.
        let _entry_ticket = self.reentrancy.try_enter(
            self.owner,
            "call_export",
            PreemptClass::for_export_name(name),
        )?;
        // M7 composition: a Delegate binding re-exports a nested-
        // component instance's canon-lift. Drive the call through the
        // nested instance's own `call_export` (which owns the correct
        // `Component`, resource tables, and canon opts for the
        // underlying lift), then propagate any post-return the nested
        // fired so the outer's counter reflects the aggregate
        // observable behaviour.
        if let Some(delegate) = self.delegate_binding_for(name) {
            let DelegateBinding {
                nested_idx,
                export_name,
            } = delegate;
            let nested = self.nested_instances.get_mut(nested_idx).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "export '{name}' delegates to nested instance #{nested_idx} which no \
                     longer exists (composition wiring corruption)"
                ))
            })?;
            let prev = nested.post_return_invocation_count;
            let results = nested.call_export(engine, &export_name, args)?;
            let delta = nested.post_return_invocation_count.saturating_sub(prev);
            self.post_return_invocation_count =
                self.post_return_invocation_count.saturating_add(delta);
            return Ok(results);
        }
        // Wall 10c: per-func projection out of an instance-typed
        // export. When the requested name isn't itself an export slot
        // (i.e. `call_export_core` would return `MissingExport`), see
        // whether it factors as `<iface_name><sep><inner_name>` where
        // `<iface_name>` names an instance-typed binding and
        // `<inner_name>` names an export on the projected nested
        // instance. The wit-bindgen 0.36 convention emits `#` as the
        // interface/func separator inside core-module export names
        // (`wasi:clocks/monotonic-clock@0.2.3#now`); the wit-parser CLI
        // + the wasm-cm inspector prefer `.`. Both are accepted here.
        if !self.exports.contains_key(name) {
            if let Some((nested_idx, inner)) = self.project_instance_export(name) {
                let nested = self.nested_instances.get_mut(nested_idx).ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "export '{name}' projects nested instance #{nested_idx} which no \
                         longer exists (composition wiring corruption)"
                    ))
                })?;
                let prev = nested.post_return_invocation_count;
                let results = nested.call_export(engine, &inner, args)?;
                let delta = nested.post_return_invocation_count.saturating_sub(prev);
                self.post_return_invocation_count =
                    self.post_return_invocation_count.saturating_add(delta);
                return Ok(results);
            }
        }
        let (out, post_return_ctx) = self.call_export_core(engine, name, args)?;
        // Automatic mode: fire post-return inline, do NOT stash debt.
        if let Some((post_return_func, host_results)) = post_return_ctx {
            engine.call(post_return_func, &host_results)?;
            self.post_return_invocation_count = self.post_return_invocation_count.saturating_add(1);
        }
        Ok(out)
    }

    /// Manual-mode counterpart to [`Self::call_export`].
    ///
    /// Behaves identically through the lower / call / lift phases —
    /// including populating the returned `Vec<ComponentValue>` — but
    /// does NOT invoke the canon lift's `(post-return)` opt. Instead,
    /// if the lift declares one, the runtime stashes a
    /// [`PendingPostReturn`] on the instance and returns; the caller
    /// MUST subsequently drive
    /// [`Self::consume_result_and_post_return`] before beginning any
    /// other export call.
    ///
    /// This is the entry point for callers that need to observe the
    /// exact ordering of "guest returns → host consumes → post-return
    /// fires" (differential-harness pins, coroutine-shaped hosts,
    /// tests of the debt-tracker itself). When the lift has no
    /// `(post-return)` opt, this behaves exactly like
    /// [`Self::call_export`] and leaves no debt.
    ///
    /// # Errors
    ///
    /// Same as [`Self::call_export`], plus
    /// [`RuntimeError::PostReturnDebtViolation`] if a prior manual-mode
    /// call has not yet been discharged.
    pub fn call_export_no_auto_post_return(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, RuntimeError> {
        // ADR-015 INV-1: same MAY_ENTER guard as the auto-post-return
        // path — see [`Self::call_export`] for the rationale.
        // D-009: `cancel-*` exports bypass the guard (mirrored here so
        // the manual-mode entry point stays behaviour-parity with the
        // automatic one).
        let _entry_ticket = self.reentrancy.try_enter(
            self.owner,
            "call_export_no_auto_post_return",
            PreemptClass::for_export_name(name),
        )?;
        // A Delegate binding's post-return lives on the nested
        // instance; the outer cannot honour a debt against a func it
        // doesn't own. The nested's own manual-mode entry point is
        // available for callers who need it — surface that fact with
        // a clean diagnostic.
        if self.delegate_binding_for(name).is_some() {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "export '{name}' delegates to a nested-component instance (M7 composition); \
                 manual-mode post-return debt must be discharged on the nested instance \
                 directly — call the nested's `call_export_no_auto_post_return` if you need \
                 that ordering"
            )));
        }
        let (out, post_return_ctx) = self.call_export_core(engine, name, args)?;
        if let Some((post_return_func, host_results)) = post_return_ctx {
            // Stash the debt; the caller must clear it via
            // `consume_result_and_post_return` before the next call.
            self.post_return_debt = Some(PendingPostReturn {
                export_name: name.into(),
                post_return_func,
                flat_result_values: host_results,
            });
        }
        Ok(out)
    }

    /// Look up an export by name and return its [`DelegateBinding`]
    /// (cloned so the borrow is released) if it is a delegate, else
    /// `None`. Callers can then split the `&mut self` borrow across
    /// [`Self::nested_instances`] without contention.
    fn delegate_binding_for(&self, name: &str) -> Option<DelegateBinding> {
        match &self.exports.get(name)?.kind {
            ExportBindingKind::Delegate(d) => Some(d.clone()),
            ExportBindingKind::Local(_)
            | ExportBindingKind::Instance(_)
            | ExportBindingKind::ImportedFunc(_) => None,
        }
    }

    /// Wall 10c: try to factor `name` as `<iface><sep><inner>` where
    /// `iface` names an instance-typed export ([`ExportBindingKind::Instance`])
    /// and `inner` is a callable export on that projected nested
    /// instance. Returns `(nested_idx, inner)` on hit, `None` on miss.
    ///
    /// Both `.` and `#` are accepted as the interface/func separator —
    /// the former mirrors the wasm-cm inspector's dotted rendering and
    /// the wit tooling's punctuation, the latter matches the wire-level
    /// core-module export names wit-bindgen emits
    /// (`wasi:clocks/monotonic-clock@0.2.3#now`). The interface name
    /// itself may contain `.` (versions like `@0.2.3` embed dots), so
    /// we scan the instance-typed export table and match by prefix
    /// rather than splitting on the punctuation first.
    fn project_instance_export(&self, name: &str) -> Option<(usize, String)> {
        for (export_name, binding) in &self.exports {
            let ExportBindingKind::Instance(inst_bind) = &binding.kind else {
                continue;
            };
            let Some(rest) = name.strip_prefix(export_name.as_str()) else {
                continue;
            };
            for sep in ['.', '#'] {
                if let Some(inner) = rest.strip_prefix(sep) {
                    if !inner.is_empty() {
                        // The nested instance is guaranteed to exist
                        // (its `nested_idx` was validated at bind time
                        // in `try_bind_instance_export`); we route
                        // unconditionally and let the nested's own
                        // `call_export` produce a
                        // [`RuntimeError::MissingExport`] keyed on
                        // `inner` if the projection points at a name
                        // the nested has not bound (that in turn is a
                        // cleaner diagnostic than a
                        // `MissingExport(composite)` at the outer).
                        //
                        // Wall 3 (M7 alias follow-through): when the
                        // binding carries a non-empty projection chain
                        // (the outer instance-typed export was
                        // introduced by `alias export instance` on a
                        // sibling's own instance-typed exports),
                        // prepend the chain to `inner` so the sibling's
                        // recursive `project_instance_export` walks
                        // through its own instance-typed exports to
                        // the ultimate sub-instance. Joining with `.`
                        // is safe because the sibling's projection
                        // logic matches by prefix scan and accepts
                        // both `.` and `#`.
                        let composed = if inst_bind.projection.is_empty() {
                            inner.into()
                        } else {
                            let mut acc = String::new();
                            for step in &inst_bind.projection {
                                if !acc.is_empty() {
                                    acc.push('.');
                                }
                                acc.push_str(step);
                            }
                            acc.push('.');
                            acc.push_str(inner);
                            acc
                        };
                        return Some((inst_bind.nested_idx, composed));
                    }
                }
            }
        }
        None
    }

    /// Discharge the pending post-return debt raised by
    /// [`Self::call_export_no_auto_post_return`].
    ///
    /// Invokes the stashed `(post-return)` func with the flat result
    /// values the guest handed back, then clears the debt and
    /// increments [`Self::post_return_invocation_count`]. The
    /// `export_name` argument MUST match the export whose call
    /// currently owes the debt — the runtime enforces LIFO-only
    /// discharge so a caller can't accidentally clear the wrong
    /// debt against a name that happens to type-match.
    ///
    /// # Errors
    ///
    /// - [`RuntimeError::PostReturnDebtViolation`] if no debt is
    ///   currently outstanding, or if `export_name` disagrees with
    ///   the export the debt was raised by.
    /// - [`RuntimeError::Engine`] if the underlying `post-return`
    ///   call itself fails.
    pub fn consume_result_and_post_return(
        &mut self,
        engine: &mut impl HostEngine,
        export_name: &str,
    ) -> Result<(), RuntimeError> {
        // ADR-015 diagnostic-clarity fix (Gap F): name the InstanceOwner
        // so a caller composing multiple RuntimeInstances can tell which
        // one owes the debt from the error string alone. The debt-owning
        // instance is `self`; its ordinal is `self.owner.as_u32()`.
        let owner_id = self.owner.as_u32();
        let debt = self.post_return_debt.take().ok_or_else(|| {
            RuntimeError::PostReturnDebtViolation(alloc::format!(
                "no pending post-return debt to discharge on instance #{owner_id} (called \
                 consume_result_and_post_return for '{export_name}' with no outstanding call)"
            ))
        })?;
        if debt.export_name != export_name {
            let owed = debt.export_name.clone();
            // Put the debt back so a subsequent call with the correct
            // name can still clear it.
            self.post_return_debt = Some(debt);
            return Err(RuntimeError::PostReturnDebtViolation(alloc::format!(
                "post-return debt on instance #{owner_id} is owed by export '{owed}', not \
                 '{export_name}' (LIFO-only discharge)"
            )));
        }
        engine.call(debt.post_return_func, &debt.flat_result_values)?;
        self.post_return_invocation_count = self.post_return_invocation_count.saturating_add(1);
        Ok(())
    }

    /// Shared core between [`Self::call_export`] and
    /// [`Self::call_export_no_auto_post_return`]. Runs the full
    /// lower / call / lift pipeline; returns the lifted result values
    /// AND — if the lift declares a `(post-return)` opt — the
    /// `(func_handle, host_results)` pair the caller still owes.
    /// When there is no post-return opt, the second tuple element is
    /// `None` and there is nothing to discharge.
    ///
    /// Refuses at the top with [`RuntimeError::PostReturnDebtViolation`]
    /// if a prior manual-mode call left debt outstanding — no export
    /// may begin while another export's post-return hasn't fired.
    #[allow(clippy::too_many_lines)]
    fn call_export_core(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        args: &[ComponentValue],
    ) -> Result<CallExportCoreOutcome, RuntimeError> {
        // ADR-015 INV-1: the MAY_ENTER guard is acquired one level up
        // in [`Self::call_export`] / [`Self::call_export_no_auto_post_return`]
        // rather than here — those are the entry points that route
        // Delegate bindings through nested instances, so acquiring the
        // ticket at that layer keeps `self.owner` "active" for the
        // duration of the delegated nested call. See the module doc
        // in `crate::reentrancy` for the enforcement scope.
        //
        // Guard: don't let a new call begin while a prior manual-mode
        // call's post-return is still outstanding.
        //
        // ADR-015 diagnostic-clarity fix (Gap F): name the InstanceOwner
        // so composed instances remain distinguishable in the error string.
        if let Some(pending) = &self.post_return_debt {
            let owed = pending.export_name.clone();
            let owner_id = self.owner.as_u32();
            return Err(RuntimeError::PostReturnDebtViolation(alloc::format!(
                "cannot begin export call '{name}' on instance #{owner_id} while \
                 post-return debt owed by '{owed}' is still outstanding — call \
                 consume_result_and_post_return first"
            )));
        }
        let binding = self
            .exports
            .get(name)
            .ok_or_else(|| RuntimeError::MissingExport(name.into()))?;

        // Take copies of the pieces we need — the closure body below
        // wants `&mut self.engine` in principle but our engine is
        // externally borrowed via the `engine` arg, so we work off
        // handle copies.
        //
        // Only `Local`-flavoured bindings can be driven from
        // `call_export_core` today. `Delegate` bindings (M7
        // cross-component projection) still route through the
        // nested-instance dispatcher which is not wired here —
        // surface a clean Unsupported diagnostic rather than reaching
        // into a variant that would need a different call path.
        let local = match &binding.kind {
            ExportBindingKind::Local(l) => l,
            ExportBindingKind::Delegate(_) => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}' is a nested-component delegate (M7 composition) — \
                     cross-component invocation through the dispatcher-callback surface is \
                     not yet wired"
                )));
            }
            ExportBindingKind::Instance(_) => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}' is instance-typed (Wall 7b) — per-func projection out \
                     of an instance-typed binding is a separate wire; call the projected \
                     export on the underlying nested instance directly"
                )));
            }
            ExportBindingKind::ImportedFunc(b) => {
                // Wall 11 (call_export routing): the shim-component
                // re-export of an outer canon-lift arg. When the
                // outer's canon-lift opts resolved at instantiate
                // time, the binding carries a full [`LocalBinding`]
                // view we can drive through the ordinary marshalling
                // pipeline — same memory/realloc/string-encoding the
                // outer's own canon-lift export would have used
                // (adapter + marshal_plan intentionally NotAttempted /
                // None; the interpreter walker's output is
                // byte-identical for this hop). When the opts didn't
                // resolve, surface the pre-Wall-11 diagnostic and let
                // the sandwich path (which reads `handle` via
                // `imported_func_handle`) stay open.
                let Some(l) = b.local.as_ref() else {
                    let cause = b
                        .local_err
                        .as_deref()
                        .unwrap_or("(no captured resolve_canon_opts error)");
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "export '{name}' is an Origin::Import re-export bound to a \
                         direct FuncHandle (Wall 11) but the outer's canon-lift did \
                         not supply resolvable canon opts — the call_export routing \
                         path needs a memory/realloc/string-encoding tuple to marshal \
                         through; the sandwich (canon-lower) path remains open. \
                         resolve_canon_opts diagnostic: {cause}"
                    )));
                };
                l
            }
        };
        // M10 R1: prefer the generated adapter when the export has
        // one bound. The adapter's flat signature matches the
        // target's, so the marshalling code that follows sees no
        // difference — only the FuncHandle it calls into.
        //
        // `adapter_available_call_count` bumps unconditionally when
        // a compiled adapter is present. `adapter_used_count` bumps
        // only when the call actually dispatched through the adapter
        // (which today is any time the adapter is present — R1 has
        // no fall-through path once the wiring succeeded at bind
        // time). The two counters were split back when the wiring
        // was deferred; keeping the split lets a future round route
        // some shapes through the interpreter for policy reasons
        // without churning the observability contract.
        // M10 R3 (ADR-007): dispatch decision has two axes.
        //
        // Axis 1 — which core function to invoke:
        // - Adapter compiled AND plan absent (memory-mode fallback,
        //   plan-disabled bench mode, or a genuine plan build error):
        //   route through `adapter_func`. The adapter wraps the target
        //   and is where the R4 fused-mode path will grow real memory
        //   ops.
        // - Adapter compiled AND plan present: the R1/R2 flat-
        //   passthrough body has nothing to add on top of a direct
        //   `core_func` call for the covered arms; skipping the
        //   adapter frame eliminates the wasmtime cross-instance call
        //   boundary cost. See ADR-007 §Consequences.
        // - No adapter: always call `core_func`.
        //
        // Axis 2 — which marshaller: the plan when present, otherwise
        // the interpreter walker. Independent of Axis 1.
        //
        // The counter split preserves observability:
        // `adapter_used_count` continues to mean "adapter frame was on
        // the call path" (so memory-mode fallback keeps its established
        // meaning). `adapter_bypassed_by_plan_count` reports how many
        // calls the plan short-circuited past the adapter frame.
        let marshal_plan = local.marshal_plan.clone();
        let (core_func, used_adapter, bypassed_by_plan) =
            match (&local.adapter, marshal_plan.is_some()) {
                (GeneratedAdapter::Compiled { .. }, true) => (local.core_func, false, true),
                (GeneratedAdapter::Compiled { adapter_func, .. }, false) => {
                    (*adapter_func, true, false)
                }
                (GeneratedAdapter::NotAttempted | GeneratedAdapter::Deferred { .. }, _) => {
                    (local.core_func, false, false)
                }
            };
        let func_ty = local.func_ty.clone();
        let opts = local.canon_opts;
        if used_adapter {
            self.adapter_available_call_count = self.adapter_available_call_count.saturating_add(1);
            self.adapter_used_count = self.adapter_used_count.saturating_add(1);
        }
        if bypassed_by_plan {
            self.adapter_available_call_count = self.adapter_available_call_count.saturating_add(1);
            self.adapter_bypassed_by_plan_count =
                self.adapter_bypassed_by_plan_count.saturating_add(1);
        }
        let component = self.component.clone();

        if args.len() != func_ty.params.len() {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "arity mismatch on export '{name}': expected {expected}, got {got}",
                expected = func_ty.params.len(),
                got = args.len(),
            )));
        }
        // §15.9 diag op 27: call_export_core entry — log arg[0]'s
        // kind + payload so we can see whether wasm-cm receives
        // Borrow(H) or something else for method's `self` arg.
        // task_id encodes the arg's discriminant: 1=S32, 2=U32,
        // 21=Own, 22=Borrow, 99=other. value_lo = handle/value.
        if let Some(first) = args.first() {
            let (kind, value) = match first {
                ComponentValue::S32(v) => (1u32, u64::from(*v as u32)),
                ComponentValue::U32(v) => (2u32, u64::from(*v)),
                ComponentValue::Own(h) => (21u32, u64::from(h.as_u32())),
                ComponentValue::Borrow(h) => (22u32, u64::from(h.as_u32())),
                _ => (99u32, 0),
            };
            crate::trace_record(27, kind, args.len() as u32, value);
        }

        // M12c call-export follow-up: async lifts return a single
        // packed-i32 status word rather than the sync scalar / aggregate
        // / memory-mode flat return, so the sync marshalling walk
        // downstream would either trap or produce garbage. Branch to a
        // dedicated dispatch loop that drives the callback state
        // machine until `task.return` fires and the payload lands in
        // `AsyncTaskTable`. See `docs/m12c-call-export-async-lift.md`.
        if opts.async_lift {
            // Async lifts always take the raw core func, not the
            // generated adapter — the adapter's flat signature was
            // synthesised for the sync scalar / aggregate return
            // shape and won't match the async lift's packed-i32
            // return convention.
            return self.call_export_async_core(
                engine,
                name,
                &component,
                &func_ty,
                args,
                &opts,
                local.core_func,
                marshal_plan.as_deref(),
            );
        }

        // ---- Params ----
        //
        // Compute the func's flat-param sequence + tuple layout, then
        // decide Flat vs Memory.
        let mut params_flat_types: Vec<wasmcm_canonical::CoreFlatType> = Vec::new();
        for (_, vt) in &func_ty.params {
            params_flat_types.append(&mut marshal::flatten_vt(&component, vt)?);
        }
        let (params_size, params_align) = params_tuple_layout(&component, &func_ty)?;
        let params_mode = flat_or_memory_params(&params_flat_types, params_size, params_align);

        // Wall 27: build the shared-registry ctx without holding any
        // guard. `ResourceCtx::with_registry` acquires + drops the
        // lock at every leaf handle op, so `call_realloc` and the
        // memory writes below run OUTSIDE any wasmcm-owned guard.
        // Guest canon-resource trampolines invoked during
        // `engine.call` can safely lock the same registry mid-call.
        let host_args: Vec<Value> = {
            let mut resources = marshal::ResourceCtx {
                resources: &self.resources,
                local_to_outer_res: None,
            };
            match params_mode {
                ParamMode::Flat => {
                    // M10 R3 (ADR-007) fast path — use the precompiled
                    // marshal plan when available. Byte-identical result
                    // to the interpreter path below; the win is a shorter
                    // per-call code path (no recursive `flatten_vt`, no
                    // per-label String allocation, no `CoreValue -> Value`
                    // intermediate Vec).
                    if let Some(plan) = marshal_plan.as_ref() {
                        plan::lower_via_plan(plan, args, &mut resources)?
                    } else {
                        let mut flat: Vec<CoreValue> = Vec::new();
                        for ((_, vt), val) in func_ty.params.iter().zip(args.iter()) {
                            let mut sub = marshal::lower_flat_value(
                                &component,
                                vt,
                                val,
                                engine,
                                opts.memory,
                                opts.realloc,
                                opts.string_encoding,
                                &mut resources,
                            )?;
                            flat.append(&mut sub);
                        }
                        marshal::to_host_values(flat)
                    }
                }
                ParamMode::Memory { size, align } => {
                    let memory = opts.memory.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "params spill to memory but no (memory) canon opt was declared".into(),
                        )
                    })?;
                    let realloc = opts.realloc.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "params spill to memory but no (realloc) canon opt was declared"
                                .into(),
                        )
                    })?;
                    let base = marshal::call_realloc(engine, realloc, align, size)?;
                    let mut cursor = base;
                    for ((_, vt), val) in func_ty.params.iter().zip(args.iter()) {
                        let fa = marshal_align(&component, vt)?;
                        let fs = marshal_size(&component, vt)?;
                        cursor = wasmcm_canonical::align_up(cursor, fa);
                        marshal::store_value_at(
                            &component,
                            vt,
                            val,
                            engine,
                            memory,
                            cursor,
                            realloc,
                            opts.string_encoding,
                            &mut resources,
                        )?;
                        cursor = cursor.saturating_add(fs);
                    }
                    #[allow(clippy::cast_possible_wrap)]
                    let ptr_arg = Value::I32(base as i32);
                    alloc::vec![ptr_arg]
                }
            }
        };

        // ---- Call ----
        //
        // Wall 27: the marshalling walk never held a wasmcm-owned
        // guard across `engine.call`; guest-side canon-resource
        // trampolines can freely lock the registry during this call
        // without contending with an outer walker.
        let host_results = engine.call(core_func, &host_args)?;

        // ---- Results ----
        let result_ty = func_ty.result.clone();
        let result_flat_types: Vec<wasmcm_canonical::CoreFlatType> = match &result_ty {
            None => Vec::new(),
            Some(vt) => marshal::flatten_vt(&component, vt)?,
        };
        let (results_size, results_align) = match &result_ty {
            None => (0, 1),
            Some(vt) => (
                marshal_size(&component, vt)?,
                marshal_align(&component, vt)?,
            ),
        };
        let results_mode = flat_or_memory_results(&result_flat_types, results_size, results_align);

        // Wall 27: same shape as the lower phase above. `ResourceCtx`
        // no longer borrows from a live guard; per-leaf locking sits
        // inside `with_registry`.
        let out: Vec<ComponentValue> = {
            let mut resources = marshal::ResourceCtx {
                resources: &self.resources,
                local_to_outer_res: None,
            };
            match (&result_ty, results_mode) {
                (None, _) => {
                    if !host_results.is_empty() {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "export '{name}' returned {n} core values but its component \
                             signature has no result",
                            n = host_results.len(),
                        )));
                    }
                    Vec::new()
                }
                (Some(vt), ParamMode::Flat) => {
                    // M10 R3 fast path (mirror of the lower side above).
                    // The plan's lift emits positional field labels;
                    // `plan::apply_result_labels` patches the declared
                    // labels back in from the func type so the caller-
                    // facing ComponentValue is bit-identical to the
                    // interpreter path.
                    if let Some(plan) = marshal_plan.as_ref() {
                        // R3: the plan pre-encoded declared field labels
                        // into the EnterRecord op, so the lifted value
                        // already carries the same labels the interpreter
                        // would produce; no post-lift walk needed.
                        let _ = vt;
                        if let Some(lifted) =
                            plan::lift_via_plan(plan, &host_results, &mut resources)?
                        {
                            alloc::vec![lifted]
                        } else {
                            alloc::vec![]
                        }
                    } else {
                        let core_vals = marshal::from_host_values(&host_results)?;
                        let mut cursor = 0usize;
                        let lifted = marshal::lift_flat_value(
                            &component,
                            vt,
                            &core_vals,
                            &mut cursor,
                            engine,
                            opts.memory,
                            opts.string_encoding,
                            &mut resources,
                        )?;
                        alloc::vec![lifted]
                    }
                }
                (Some(vt), ParamMode::Memory { .. }) => {
                    let memory = opts.memory.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "result spills to memory but no (memory) canon opt was declared"
                                .into(),
                        )
                    })?;
                    let ptr = match host_results.as_slice() {
                        [Value::I32(p)] => {
                            #[allow(clippy::cast_sign_loss)]
                            {
                                *p as u32
                            }
                        }
                        other => {
                            return Err(RuntimeError::Unsupported(alloc::format!(
                                "memory-mode result expects one i32 pointer, got {n} core values",
                                n = other.len()
                            )));
                        }
                    };
                    let lifted = marshal::load_value_at(
                        &component,
                        vt,
                        engine,
                        memory,
                        ptr,
                        opts.string_encoding,
                        &mut resources,
                    )?;
                    alloc::vec![lifted]
                }
            }
        };

        // ---- M5 post-return (delegated to caller) ----
        //
        // Per CanonicalABI.md §canon lift, when a lifted export
        // declares a `(post-return)` opt, the runtime MUST invoke
        // that func AFTER the caller has consumed the returned
        // values so the guest can reclaim any memory it realloc'd
        // for the return payload. The post-return receives the same
        // flat core values the lift returned.
        //
        // `call_export_core` returns the (func, flat_values) pair
        // for the caller to sequence — `call_export` fires it
        // immediately (automatic mode), while
        // `call_export_no_auto_post_return` stashes it as debt on the
        // instance (manual mode).
        let post_return_ctx = opts
            .post_return
            .map(|post_return_func| (post_return_func, host_results));

        Ok((out, post_return_ctx))
    }

    /// M12c call-export follow-up — dispatch loop for async lifts.
    ///
    /// The async lift ABI differs from the sync path on the return
    /// side only: the core func returns a single packed-i32 status
    /// word instead of a flat scalar / aggregate / memory-mode value.
    /// The lift's payload (if any) leaves the guest through the
    /// `task.return` trampoline, which stashes a `ComponentValue`
    /// into [`AsyncTaskTable`] out-of-band. This method:
    ///
    ///   1. Marshals params byte-identically to the sync path.
    ///   2. Invokes the async lift's core func, ignoring the packed
    ///      status word — the guest's own body-side `task.return`
    ///      call is the load-bearing signal.
    ///   3. Short-circuits when [`Self::task_return_completed`] fires,
    ///      which happens for any lift whose body invokes `task.return`
    ///      before returning to the runtime (the common M12c
    ///      "synchronous body" shape wit-bindgen 0.60 emits for an
    ///      `async fn` whose future resolves immediately).
    ///   4. If task.return has NOT fired after the initial call and a
    ///      callback is bound, drives the callback state machine per
    ///      the design doc §5.3 until [`Self::task_return_completed`]
    ///      goes true or the callback loop hits an unsupported wait
    ///      state (surfaced as a clean `Unsupported` diagnostic
    ///      naming the export).
    ///   5. Retrieves the value via [`Self::take_task_return`] and
    ///      wraps it as the lifted result.
    ///
    /// Non-goals for this M12c-follow-up implementation (per design
    /// §10): interleaved subtasks, backpressure-triggered pauses,
    /// host-initiated cancellation, stream reads inside the lift
    /// body, and lifts with `opts.callback = None` (rejected with an
    /// Unsupported diagnostic — every wit-bindgen 0.60 async emit
    /// pairs `async_` with a callback).
    ///
    /// # `post_return` on async lifts
    ///
    /// Refused for M12c: no fixture covers the async lifecycle point
    /// for `post_return` and defaulting to the sync path's timing
    /// (after caller consumes the value) is a guess. Surfaces as an
    /// explicit `Unsupported` diagnostic if a component declares
    /// `async_ + post_return`.
    #[allow(clippy::too_many_arguments)]
    fn call_export_async_core(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        component: &Arc<Component>,
        func_ty: &FuncType,
        args: &[ComponentValue],
        opts: &ResolvedCanonOpts,
        core_func: FuncHandle,
        marshal_plan: Option<&plan::MarshalPlan>,
    ) -> Result<CallExportCoreOutcome, RuntimeError> {
        // §10 non-goal 5: refuse async lifts without a callback. wit-
        // bindgen 0.60 always pairs `async_` with `callback`; a lift
        // declaring `async_ = true, callback = None` is a producer-
        // side error we can't drive the state machine for.
        let callback = opts.callback.ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "export '{name}' declares opts.async_ (or opts.always_task_return) but no \
                 opts.callback — the M12c call-export loop needs the callback to sequence \
                 the async state machine. wit-bindgen 0.60 pairs both; a lift with async \
                 but no callback is a producer-side error."
            ))
        })?;

        // §10 non-goal (post-return): refuse until the async lifecycle
        // point for post_return is fixture-verified. Sync path invokes
        // post_return after caller consumes; whether the async path
        // fires at the same point (after `take_task_return`) is a
        // Canon-spec-defined assumption not yet exercised.
        if opts.post_return.is_some() {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "export '{name}' declares opts.async_ + opts.post_return: async post_return \
                 follow-up not wired in this M12c pass — no fixture covers the lifecycle \
                 timing. Sync post_return works; async is deferred."
            )));
        }

        // Tier-B: allocate a fresh task id and mark it current for the
        // whole lift + callback loop. Every `context.set`/`context.get`
        // from the guest keys against this id via the trampolines
        // synthesized in `synthesize_context_{get,set}_trampoline`, so
        // a JSPI-driven callback re-entry that unwinds the wasm-cm
        // host stack still reads the pointer the lift stashed. Task-#14
        // audit's per-lift reset is subsumed by this begin/end pair.
        //
        // Scope guard ends the task on any exit path (success, `?`
        // error, or the callback-cap timeout) — leaving a task
        // in-flight would cause the next call_export_async_core to
        // trip `begin_task`'s single-task-per-runtime debug_assert.
        let _task_id = self.async_task.lock().begin_task();
        let _task_guard = AsyncTaskGuard {
            table: Arc::clone(&self.async_task),
        };

        // ---- Params (byte-identical to the sync path in
        // `call_export_core`) ----
        let mut params_flat_types: Vec<wasmcm_canonical::CoreFlatType> = Vec::new();
        for (_, vt) in &func_ty.params {
            params_flat_types.append(&mut marshal::flatten_vt(component, vt)?);
        }
        let (params_size, params_align) = params_tuple_layout(component, func_ty)?;
        let params_mode = flat_or_memory_params(&params_flat_types, params_size, params_align);

        let host_args: Vec<Value> = {
            let mut resources = marshal::ResourceCtx {
                resources: &self.resources,
                local_to_outer_res: None,
            };
            match params_mode {
                ParamMode::Flat => {
                    if let Some(plan) = marshal_plan {
                        plan::lower_via_plan(plan, args, &mut resources)?
                    } else {
                        let mut flat: Vec<CoreValue> = Vec::new();
                        for ((_, vt), val) in func_ty.params.iter().zip(args.iter()) {
                            let mut sub = marshal::lower_flat_value(
                                component,
                                vt,
                                val,
                                engine,
                                opts.memory,
                                opts.realloc,
                                opts.string_encoding,
                                &mut resources,
                            )?;
                            flat.append(&mut sub);
                        }
                        marshal::to_host_values(flat)
                    }
                }
                ParamMode::Memory { size, align } => {
                    let memory = opts.memory.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "async-lift params spill to memory but no (memory) canon opt was declared".into(),
                        )
                    })?;
                    let realloc = opts.realloc.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "async-lift params spill to memory but no (realloc) canon opt was declared"
                                .into(),
                        )
                    })?;
                    let base = marshal::call_realloc(engine, realloc, align, size)?;
                    let mut cursor = base;
                    for ((_, vt), val) in func_ty.params.iter().zip(args.iter()) {
                        let fa = marshal_align(component, vt)?;
                        let fs = marshal_size(component, vt)?;
                        cursor = wasmcm_canonical::align_up(cursor, fa);
                        marshal::store_value_at(
                            component,
                            vt,
                            val,
                            engine,
                            memory,
                            cursor,
                            realloc,
                            opts.string_encoding,
                            &mut resources,
                        )?;
                        cursor = cursor.saturating_add(fs);
                    }
                    #[allow(clippy::cast_possible_wrap)]
                    let ptr_arg = Value::I32(base as i32);
                    alloc::vec![ptr_arg]
                }
            }
        };

        // ---- Initial async-lift invocation ----
        //
        // Return convention per Canon.md §Async lift is a single packed
        // i32 whose low bits carry a `SubtaskState`-shaped code and
        // whose high bits carry a waitable handle when the state is a
        // wait state. The `RETURNED` state carries handle=0 because the
        // runtime consults `AsyncTaskTable::take_return_value` for the
        // payload; the design doc's earlier "three-word return"
        // description was pre-verification and is retracted in §15.1
        // of `docs/m12c-call-export-async-lift.md`.
        //
        // We don't currently unpack the status word: for the M12c
        // single-task synchronous body shape (the only shape this pass
        // covers — see §10 non-goals for what's out of scope), the
        // guest's lift body invokes `task.return` before returning, so
        // `task_return_completed()` is `true` after this call and the
        // callback loop below no-ops on iteration 1. Documenting the
        // packed-status semantics here so a future extension for
        // scheduler-driven bodies has the wire evidence in reach.
        let _packed_status = engine.call(core_func, &host_args)?;

        // ---- Callback state-machine loop ----
        //
        // Per design doc §5.3: check `task_return_completed` first. In
        // the M12c synchronous-body shape (foo/bar in the fixture,
        // counter's mount/command in the parent's guest) this short-
        // circuits on iteration 1 and the callback is never invoked.
        //
        // Otherwise, decode the callback's return code and dispatch
        // the next event accordingly. wit-bindgen 0.44 encodes the
        // guest's next-state request in the return word:
        //
        //   low 4 bits: CALLBACK_CODE_{EXIT, YIELD, WAIT, POLL}
        //   high bits (WAIT/POLL only): waitable-set handle to wait on
        //
        // Per `~/.cargo/registry/.../wit-bindgen-rt-0.44.0/src/async_support.rs`
        // lines 306-309. The callback ABI is `(event: i32,
        // waitable_handle: i32, code: i32) -> i32` per
        // `docs/m12c-call-export-async-lift.md` §15.2 (wire-verified).
        //
        // Actions:
        //   * EXIT → break; the guest is done (task.return likely
        //     already fired, or the guest is exiting from a cancel).
        //   * YIELD → re-invoke with EVENT_NONE (waker-driven self-
        //     reschedule); resets the consecutive-NONE cap.
        //   * WAIT | POLL → extract set handle, drain the local wake
        //     queue for that set (populated by `fire_wake_on_sets`).
        //     If a wake is ready, re-invoke with (ordinal, waitable,
        //     code). If empty on WAIT, we have no scheduler on the
        //     stack — refuse with a diagnostic. If empty on POLL,
        //     tick EVENT_NONE (POLL asks "is anything ready?" and
        //     tolerates "no").
        //
        // The cap counts CONSECUTIVE EVENT_NONE ticks without
        // progress — YIELD and wake-fed WAIT/POLL don't trip it.
        // Prevents both hangs and misclassification of legitimate
        // event-driven progress.
        //
        // Constants match wit-bindgen-rt 0.44:
        const CALLBACK_CODE_EXIT: i32 = 0;
        const CALLBACK_CODE_YIELD: i32 = 1;
        const CALLBACK_CODE_WAIT: i32 = 2;
        const CALLBACK_CODE_POLL: i32 = 3;
        const CALLBACK_CODE_MASK: i32 = 0xf;
        const CONSECUTIVE_NONE_CAP: u32 = 8;

        let mut consecutive_none: u32 = 0;
        // Prime with EVENT_NONE — wit-bindgen's `start_task` also
        // begins with EVENT_NONE from its inline callback invocation
        // (async_support.rs:374), so this matches the shape the guest
        // already saw when its wrapper returned control to us.
        #[allow(clippy::cast_possible_wrap)]
        let mut next_event: (i32, i32, i32) = (waitable_event::NONE as i32, 0, 0);
        while !self.task_return_completed() {
            let cb_rets = engine.call(
                callback,
                &[
                    Value::I32(next_event.0),
                    Value::I32(next_event.1),
                    Value::I32(next_event.2),
                ],
            )?;
            let cb_ret = match cb_rets.first() {
                Some(Value::I32(x)) => *x,
                _ => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "export '{name}': async callback returned no i32 (got {n} values)",
                        n = cb_rets.len(),
                    )));
                }
            };
            match cb_ret & CALLBACK_CODE_MASK {
                CALLBACK_CODE_EXIT => break,
                CALLBACK_CODE_YIELD => {
                    #[allow(clippy::cast_possible_wrap)]
                    {
                        next_event = (waitable_event::NONE as i32, 0, 0);
                    }
                    consecutive_none = 0;
                }
                code @ (CALLBACK_CODE_WAIT | CALLBACK_CODE_POLL) => {
                    #[allow(clippy::cast_sign_loss)]
                    let set_handle = (cb_ret >> 4) as u32;
                    match self.drain_wake_for_set(set_handle) {
                        Some((ordinal, waitable, payload_code)) => {
                            #[allow(clippy::cast_possible_wrap)]
                            {
                                next_event = (
                                    ordinal as i32,
                                    waitable as i32,
                                    payload_code as i32,
                                );
                            }
                            consecutive_none = 0;
                        }
                        None if code == CALLBACK_CODE_POLL => {
                            #[allow(clippy::cast_possible_wrap)]
                            {
                                next_event = (waitable_event::NONE as i32, 0, 0);
                            }
                            consecutive_none = consecutive_none.saturating_add(1);
                        }
                        None => {
                            return Err(RuntimeError::Unsupported(alloc::format!(
                                "export '{name}': callback requested WAIT on set \
                                 0x{set_handle:x} with no wake ready and no scheduler on the \
                                 stack. M12e-beta.4 follow-up. See \
                                 docs/m12c-call-export-async-lift.md §15.8."
                            )));
                        }
                    }
                }
                other => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "export '{name}': callback returned unknown code {other} (raw \
                         cb_ret=0x{cb_ret:x}); wit-bindgen-rt 0.44 defines EXIT=0, \
                         YIELD=1, WAIT=2, POLL=3."
                    )));
                }
            }
            if consecutive_none >= CONSECUTIVE_NONE_CAP {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}': {CONSECUTIVE_NONE_CAP} consecutive EVENT_NONE polls \
                     without task.return or a wake — guest appears stuck. Suggests a \
                     wake source (host stream.write, subtask return) never fired."
                )));
            }
        }

        // ---- Take the captured task.return payload ----
        //
        // `synthesize_task_return_trampoline` (`lib.rs:8017`) captured
        // a fully-lifted `ComponentValue` into `AsyncTaskTable` when
        // the guest called `task.return` from the lift body — no
        // additional marshalling is needed here.
        //
        // A lift declaring `always_task_return = true` MUST invoke
        // `task.return` before returning; a lift with `async_ = true`
        // that returns unit-shaped may skip `task.return` entirely.
        // We treat "no capture and no declared result" as an empty
        // return; "no capture but a declared result" is a guest bug
        // (the lift finished without producing the value it promised)
        // and surfaces as an `Unsupported` diagnostic naming the export.
        let captured = self.take_task_return();
        let out: Vec<ComponentValue> = match (func_ty.result.as_ref(), captured) {
            (None, None) => Vec::new(),
            (Some(_), Some(v)) => alloc::vec![v],
            (Some(vt), None) => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}': async lift declared result type {vt:?} but never \
                     called `task.return` before completion — either the guest body \
                     exited without producing the promised value or the task.return \
                     trampoline is not synthesised on this instance"
                )));
            }
            (None, Some(_)) => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}': async lift declared no result type but the guest \
                     called `task.return` with a value — producer-side type mismatch"
                )));
            }
        };

        // No post-return on async lifts (refused above).
        Ok((out, None))
    }
}

/// Return shape of [`RuntimeInstance::call_export_core`]. First
/// element is the lifted result vector; second is the pending
/// `(post-return-func, flat-values)` pair the caller still owes, or
/// `None` if the lift declared no `(post-return)` opt.
type CallExportCoreOutcome = (Vec<ComponentValue>, Option<(FuncHandle, Vec<Value>)>);

/// Compute a func's params-tuple size + alignment for the memory-mode
/// spill layout.
fn params_tuple_layout(component: &Component, ty: &FuncType) -> Result<(u32, u32), RuntimeError> {
    if ty.params.is_empty() {
        return Ok((0, 1));
    }
    let mut cursor: u32 = 0;
    let mut max_align: u32 = 1;
    for (_, vt) in &ty.params {
        let a = marshal_align(component, vt)?;
        let s = marshal_size(component, vt)?;
        if a > max_align {
            max_align = a;
        }
        cursor = wasmcm_canonical::align_up(cursor, a);
        cursor = cursor.saturating_add(s);
    }
    Ok((wasmcm_canonical::align_up(cursor, max_align), max_align))
}

fn marshal_size(component: &Component, vt: &ValType) -> Result<u32, RuntimeError> {
    marshal::size_of_vt(component, vt)
}

fn marshal_align(component: &Component, vt: &ValType) -> Result<u32, RuntimeError> {
    marshal::align_of_vt(component, vt)
}

// -----------------------------------------------------------------------------
// Internal cached-export state.
// -----------------------------------------------------------------------------

/// One cached export.
#[derive(Debug)]
struct ExportBinding {
    /// Where the callable body lives: either directly in this
    /// instance's own canon-lift table (`Local`) or a delegate that
    /// re-exports a nested-component instance's canon-lift binding
    /// (`Delegate`, M7 composition).
    kind: ExportBindingKind,
}
/// The flavours of [`ExportBinding`] the runtime tracks.
#[derive(Debug, Clone)]
enum ExportBindingKind {
    /// A canon-lift-backed export whose core func / memory / realloc /
    /// post-return all live in the same [`RuntimeInstance`] that owns
    /// this binding.
    Local(LocalBinding),
    /// A projection through a nested-component instance's exported
    /// canon-lift binding (M7). The outer instance re-exports the
    /// nested export by name; the actual lift / lower is driven by the
    /// nested instance's own `call_export` when the delegate is
    /// invoked.
    Delegate(DelegateBinding),
    /// Wall 7b: an instance-typed export — the outer component
    /// re-exports a nested-component instance under a wire name (the
    /// wit-bindgen 0.36 shim-component pattern:
    /// `(export "wasi:clocks/monotonic-clock@0.2.3" (instance
    /// $shim-instance))`). The stored `nested_idx` points into
    /// [`RuntimeInstance::nested_instances`]; per-func projection
    /// out of the instance-typed binding is a separate wire (call
    /// paths through it are not yet wired at this milestone).
    Instance(#[allow(dead_code)] InstanceExportBinding),
    /// Wall 11: a func-typed export whose `Origin::Import` chases back
    /// to a func-typed import satisfied by a direct callable handle
    /// (see [`RefImportSource::Func`]). The shim-component pattern
    /// emits this shape: `import "import-func-<name>" (func)` +
    /// `export "<name>" (func import-slot)`. Holds the resolved handle
    /// plus the component-level func type so a later
    /// canon-lower target walker (or introspection call) can pull the
    /// callable out and shape-check it against the caller.
    ImportedFunc(ImportedFuncBinding),
}

/// The `Instance` flavour of [`ExportBindingKind`] (Wall 7b). Holds
/// the nested-instance ordinal so a future call path can project a
/// named func out of the underlying [`RuntimeInstance`] without
/// re-walking the outer component's export list.
///
/// Wall 3 (M7 alias-space follow-through): when the outer component
/// re-exports an instance via `alias export instance`, the actual
/// instance being projected lives *inside* one of the outer's
/// materialised nested instances (`outer.nested_instances[nested_idx]`)
/// under a chain of interface-typed exports. `projection` records that
/// chain in application order (the first name is the outermost export
/// on the sibling to project, the last is the innermost). An empty
/// projection means the binding refers to the nested instance directly
/// (the classic Wall 7b `Origin::Definition` shape).
#[derive(Debug, Clone)]
struct InstanceExportBinding {
    /// Ordinal into [`RuntimeInstance::nested_instances`] naming the
    /// nested component instance being re-exported (or, for an aliased
    /// chain, the sibling nested instance rooting the projection).
    #[allow(dead_code)]
    nested_idx: usize,
    /// Chain of interface-export names to project through after
    /// reaching `nested_instances[nested_idx]`. Empty for the direct
    /// (non-aliased) case.
    #[allow(dead_code)]
    projection: Vec<String>,
}

/// The `ImportedFunc` flavour of [`ExportBindingKind`] (Wall 11).
///
/// Populated when a nested component (typically a wit-bindgen 0.36
/// shim-component) re-exports one of its own `Origin::Import` funcs
/// under an interface-conventional name. The outer that instantiated
/// the shim supplied the underlying callable via a
/// [`RefImportSource::Func`] arg — this binding pins the resolved
/// [`FuncHandle`] plus the component-level [`FuncType`] so the outer
/// runtime's cross-component invocation path can find a callable when
/// walking through the shim's exports.
///
/// Wall 11 (call_export routing): when the outer's canon-lift opts
/// resolved at Instantiate time (see [`RefImportSource::Func::canon_opts`]),
/// `local` is populated with a full [`LocalBinding`] view — same
/// `core_func` / `func_ty` / `canon_opts` the outer's own canon-lift
/// export would have produced. That view lets `call_export_core`
/// dispatch this binding through the ordinary canonical-ABI
/// lower/call/lift pipeline (adapter + plan disabled — the shim
/// pattern doesn't own those optimisation caches). When the outer
/// canon opts didn't resolve (M4 Wall-5 fixture shape), `local` is
/// `None` and `call_export` surfaces the pre-Wall-11 Unsupported
/// diagnostic; the sandwich-only [`RuntimeInstance::imported_func_handle`]
/// accessor still reads `handle`/`func_ty` in that case.
#[derive(Debug, Clone)]
struct ImportedFuncBinding {
    /// Direct callable handle for the underlying core func. Kept as a
    /// standalone field (not read out of `local`) so the sandwich
    /// canon-lower target walker can retrieve it even when the
    /// call_export routing view isn't materialised.
    handle: FuncHandle,
    /// Component-level signature the shim's export declares. Same
    /// standalone rationale as `handle`.
    func_ty: FuncType,
    /// Full local-binding view materialised at bind time when the
    /// outer's canon-lift opts resolved. Present enables
    /// `call_export_core` routing; absent surfaces the pre-Wall-11
    /// Unsupported diagnostic.
    local: Option<LocalBinding>,
    /// Stage-1 diagnostic uplift: when `local` is `None`, carries the
    /// swallowed `resolve_canon_opts` error message threaded through
    /// from [`RefImportSource::Func::canon_opts_err`]. Included in the
    /// `call_export` diagnostic so callers see WHY resolution failed.
    local_err: Option<alloc::string::String>,
}

/// The `Local` flavour of [`ExportBindingKind`] — the M3–M6 shape.
#[derive(Debug, Clone)]
struct LocalBinding {
    /// Runtime handle for the core func the canon lift wraps.
    core_func: FuncHandle,
    /// Owned copy of the canon lift's declared func type. Cloned once
    /// at bind time so `call_export` can walk it without holding a
    /// borrow into the source component.
    func_ty: FuncType,
    /// Scalar-only signature cache, kept for the M3 shim path.
    signature: SignatureCache,
    /// Resolved canon-opt bag (M3 review finding P0 #7).
    canon_opts: ResolvedCanonOpts,
    /// M10 R1: outcome of the generated-adapter attempt for this
    /// export. Populated at bind time from the [`Runtime`]-level
    /// compile cache.
    ///
    /// Layered semantics:
    /// - [`GeneratedAdapter::NotAttempted`] — the runtime's
    ///   [`AdapterPolicy`] is [`AdapterPolicy::Disabled`], so we never
    ///   ran the generator.
    /// - [`GeneratedAdapter::Compiled`] — the generator produced a
    ///   flat-form adapter module and [`HostEngine::compile`] accepted
    ///   the bytes. The [`ModuleHandle`] is cached on the runtime and
    ///   the [`FuncType`] hash is the cache key. At call time we still
    ///   fall back to the interpreter — see the field docstring below
    ///   — but the counter on [`RuntimeInstance`] reflects that the
    ///   generated path was available.
    /// - [`GeneratedAdapter::Deferred`] — the generator refused (the
    ///   shape needs memory-mode marshalling, or the shape is in a
    ///   deferred value family). The `reason` field captures the exact
    ///   [`GenError`] so a debug/log dump can distinguish
    ///   memory-mode-not-yet-implemented from
    ///   unsupported-value-family.
    adapter: GeneratedAdapter,
    /// M10 R3 (ADR-007): compiled marshal plan for the
    /// scalar/record/tuple/enum/flags/own/borrow surface. `Some` iff
    /// [`plan::MarshalPlan::try_build`] accepted the shape at bind
    /// time.
    ///
    /// When present, [`RuntimeInstance::call_export_core`] executes
    /// the plan in place of `marshal::lower_flat_value` /
    /// `lift_flat_value` AND skips the compiled-adapter frame
    /// (calling `core_func` directly). When absent, the interpreter
    /// path handles the call unchanged.
    marshal_plan: Option<Arc<plan::MarshalPlan>>,
}

/// Whether the generated-adapter path is enabled for a runtime. See
/// [`Runtime::set_adapter_policy`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum AdapterPolicy {
    /// Every canon-lift export the R1 generator can handle is fed
    /// through [`wasmcm_adapter_gen::generate_lift_adapter`] at bind
    /// time and the resulting module is compiled + cached on the
    /// runtime. Default for `Runtime::new`.
    AutoCompile,
    /// Skip generation entirely. `call_export` behaves exactly as it
    /// did pre-M10 — every call goes through the interpreter.
    Disabled,
}

/// Bind-time outcome of the generated-adapter attempt for one export.
/// Stored on [`LocalBinding::adapter`].
#[derive(Debug, Clone)]
enum GeneratedAdapter {
    /// The runtime's [`AdapterPolicy`] is [`AdapterPolicy::Disabled`],
    /// or the export was bound before the R1 wiring landed.
    NotAttempted,
    /// The generator + engine compiled a flat-form adapter module and
    /// the runtime instantiated it against the underlying target func.
    /// [`Self::Compiled::adapter_func`] is the pre-resolved
    /// `"adapter"` export ready to be called in place of `core_func`
    /// on the interpreter path.
    Compiled {
        /// The compiled adapter module — owned by
        /// [`Runtime::adapter_cache`]; [`ModuleHandle`] is `Copy`, so
        /// this is a shallow copy for diagnostics.
        #[allow(dead_code)]
        module: ModuleHandle,
        /// One-time instantiation of `module` with the target func
        /// bound as its `f0` import. Kept alive for the lifetime of
        /// the [`RuntimeInstance`] so the [`Self::Compiled::adapter_func`]
        /// handle it produced stays live.
        #[allow(dead_code)]
        adapter_instance: InstanceHandle,
        /// The `"adapter"` export of `adapter_instance`. Call this
        /// with the same flat args the target expects; the adapter
        /// body forwards them and returns whatever the target
        /// returned.
        adapter_func: FuncHandle,
    },
    /// The generator refused. Kept as diagnostic breadcrumb so a
    /// `Debug`-print / log dump can distinguish memory-mode-deferred
    /// shapes from unsupported-value-family shapes. Not surfaced to
    /// callers — call_export falls back to the interpreter path
    /// transparently.
    Deferred {
        /// Short static reason string, extracted from the
        /// [`wasmcm_adapter_gen::GenError`] variant.
        #[allow(dead_code)]
        reason: &'static str,
    },
}

/// Which side of the canon boundary a cached adapter serves.
///
/// The R1 flat-passthrough bodies are byte-identical between the two,
/// but the runtime still partitions the cache on direction so:
/// - The R2 round can diverge lift vs lower without invalidating the
///   whole cache in one revision.
/// - Callers reading the cache can see at a glance whether a lift
///   adapter has a matching lower adapter compiled, without having
///   to fingerprint the body bytes.
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum AdapterDirection {
    Lift,
    #[allow(dead_code)] // wired via a follow-up runtime entry point; keeps API stable now.
    Lower,
}

/// Cache key for [`Runtime::adapter_cache`]. Normalises canon-opt
/// indices to their *presence* only so alias-chain differences (which
/// don't change the emitted adapter body) don't split the cache: two
/// components whose canon-lift for `add(u32, u32) -> u32` differ only
/// in which core-func index the target lives at still share a cache
/// entry.
///
/// # What the key includes
///
/// - `fingerprint` — the flat form of the [`FuncType`] with all
///   `ValType::Ref` references resolved through the source component
///   (so two components with textually different type-idx spaces but
///   the same wire shape share a cache row).
/// - `direction` — canon lift vs canon lower. Even though the R1
///   flat-passthrough bodies are byte-identical, the R2 round will
///   diverge them; keying up front means the eventual split is a
///   generator change, not a cache-invalidation event.
/// - `has_post_return` — the `(post-return)` canon opt adds an extra
///   `call` opcode + result-scratch locals. Lift-only concern (lower
///   never carries post-return per spec).
/// - `string_encoding` — accepted-but-unused by the R1 body, but
///   included in the key so once the R2 body starts emitting
///   `string.encode_*` / `list<char>.encode_*` op sequences, two
///   lifts of the same func type under `utf-8` vs `utf-16` land in
///   distinct cache rows without further plumbing.
///
/// # What the key deliberately excludes
///
/// - Component identity — the emitted bytes are a pure function of
///   the shape + opts, so two components exposing the same wire
///   shape share one compilation. Including a component id would
///   defeat the whole point of the cache.
/// - Concrete `memory` / `realloc` / core-target indices — those are
///   alias-chain artifacts; the generator normalises them to `0` /
///   `0` when emitting bytes.
/// - Any instance pointer or per-call state — the cache maps shapes
///   to compiled modules; each instantiation of a shape gets its own
///   `InstanceHandle` at call time.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct AdapterCacheKey {
    fingerprint: FuncTypeFingerprint,
    direction: AdapterDirection,
    has_post_return: bool,
    string_encoding: u8,
}

/// Fold [`wasmcm_canonical::StringEncoding`] into a small `u8` tag
/// suitable for use inside [`AdapterCacheKey`] (which needs `Ord` for
/// the [`BTreeMap`] backing the cache).
const fn string_encoding_tag(e: StringEncoding) -> u8 {
    match e {
        StringEncoding::Utf8 => 0,
        StringEncoding::Utf16 => 1,
        StringEncoding::Latin1Utf16 => 2,
    }
}

/// One entry in [`Runtime::adapter_cache`]. Today it only holds the
/// compiled module; the reason we don't return a bare `ModuleHandle`
/// is future growth — e.g. the R2 round will add a per-shape
/// pre-instantiated `FuncHandle` here once the import-wiring path
/// exists.
#[derive(Debug, Clone)]
struct AdapterCacheEntry {
    module: ModuleHandle,
}

/// Structural fingerprint of a [`FuncType`] with all `ValType::Ref`
/// references resolved through the source component. Two funcs with
/// the same wire shape produce the same fingerprint even when their
/// type-idx spaces are laid out differently.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct FuncTypeFingerprint {
    params: alloc::vec::Vec<DefValFingerprint>,
    result: Option<DefValFingerprint>,
    is_async: bool,
}

/// Structural fingerprint of a resolved defined value type. Skipping
/// label strings (fields, cases) — the wire form is layout-only, so
/// two records that differ only in field labels share a fingerprint
/// and thus a compiled adapter.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum DefValFingerprint {
    Prim(u8),
    Record(alloc::vec::Vec<DefValFingerprint>),
    Tuple(alloc::vec::Vec<DefValFingerprint>),
    Flags(u32),
    Enum(u32),
    Variant(alloc::vec::Vec<Option<DefValFingerprint>>),
    Option(alloc::boxed::Box<DefValFingerprint>),
    Result {
        ok: Option<alloc::boxed::Box<DefValFingerprint>>,
        err: Option<alloc::boxed::Box<DefValFingerprint>>,
    },
    Handle,
    /// Sentinel for value families the R1 generator refuses. Present
    /// so the fingerprint is total; entries carrying it never make it
    /// into the cache because generation errors first.
    Unsupported,
}

/// The `Delegate` flavour of [`ExportBindingKind`] (M7 composition).
#[derive(Debug, Clone)]
struct DelegateBinding {
    /// Ordinal into [`RuntimeInstance::nested_instances`] naming the
    /// nested component instance that actually owns the canon-lift
    /// binding.
    nested_idx: usize,
    /// Export name to look up on that nested instance. Together with
    /// `nested_idx` this uniquely identifies the underlying
    /// [`LocalBinding`] the delegate forwards to.
    export_name: String,
}

/// A digested version of the IR's [`wasmcm_ir::FuncType`] used by
/// [`RuntimeInstance::call_scalar_export`] for its early scalar-only
/// diagnostic. [`RuntimeInstance::call_export`] does not consult this
/// cache — the general path walks the full type shape via
/// [`crate::marshal`] every call.
#[derive(Debug, Clone)]
struct SignatureCache {
    params: Vec<ParamSlot>,
    result: ResultSlot,
}

impl SignatureCache {
    fn from_func_type(ty: &wasmcm_ir::FuncType) -> Self {
        let params = ty
            .params
            .iter()
            .map(|(_, vt)| ParamSlot::from_valtype(vt))
            .collect();
        let result = match &ty.result {
            None => ResultSlot::None,
            Some(vt) => match ParamSlot::from_valtype(vt) {
                ParamSlot::Scalar(p) => ResultSlot::Scalar(p),
                ParamSlot::NonScalar { kind } => ResultSlot::NonScalar { kind },
            },
        };
        Self { params, result }
    }
}

#[derive(Debug, Copy, Clone)]
enum ParamSlot {
    Scalar(PrimValType),
    NonScalar { kind: &'static str },
}

#[derive(Debug, Copy, Clone)]
enum ResultSlot {
    None,
    // The scalar prim discriminant is stored so a future diagnostic
    // path can name the offending type; the shim itself doesn't read
    // it back today.
    Scalar(#[allow(dead_code)] PrimValType),
    NonScalar { kind: &'static str },
}

impl ParamSlot {
    fn from_valtype(vt: &ValType) -> Self {
        match vt {
            ValType::Prim(p) if is_scalar_prim(*p) => Self::Scalar(*p),
            ValType::Prim(PrimValType::String) => Self::NonScalar { kind: "string" },
            ValType::Prim(PrimValType::ErrorContext) => Self::NonScalar {
                kind: "error-context",
            },
            ValType::Prim(_) => Self::NonScalar {
                kind: "unknown-prim",
            },
            ValType::Ref(_) => Self::NonScalar {
                kind: "aggregate-or-resource",
            },
        }
    }
}

const fn is_scalar_prim(p: PrimValType) -> bool {
    matches!(
        p,
        PrimValType::Bool
            | PrimValType::S8
            | PrimValType::U8
            | PrimValType::S16
            | PrimValType::U16
            | PrimValType::S32
            | PrimValType::U32
            | PrimValType::S64
            | PrimValType::U64
            | PrimValType::F32
            | PrimValType::F64
            | PrimValType::Char
    )
}

/// M7 / Wall 5: given a nested-component instantiate arg whose target
/// is an index into one of the outer component's sort spaces, walk
/// back to a [`RefImportSource`] the target component's declared
/// import can consume.
///
/// Recognised shapes:
///
/// - `SortIdx::Func(FuncIdx)` with `Origin::Alias(...)` — the alias
///   must be `Alias::InstanceExport { sort: Func, instance, name }`.
///   The `instance` ordinal names a component-level instance which
///   must map back to a nested-component instantiate we already
///   materialised in `nested_instances`. Returned as
///   [`RefImportSource::Instance`].
/// - `SortIdx::Func(FuncIdx)` with `Origin::Canon(canon_ordinal)` —
///   the outer applied a `canon lift` (typically to expose a main-
///   module core-func at component level) and now passes that
///   component-func into a nested component's instantiation.
///   wit-bindgen 0.36's shim-component pattern relies on this shape:
///   the shim declares `import-func-<name>: func` and simply re-
///   exports it under an interface-conventional name.
///
///   The runtime satisfies this import with a [`RefImportSource::HostCallback`]
///   whose dispatch traps if invoked. The shim-component pattern
///   never invokes the passed-in func at instantiate time (it just
///   re-exports it), so the trap only ever fires if a later call path
///   drives the shim's exported func through this stub — which is
///   itself a wire not yet closed. The diagnostic pins the ordinal
///   so the eventual wire (Wall N+1) knows exactly what to route.
/// - `SortIdx::Instance(InstanceIdx)` with `Origin::Definition(k)` —
///   resolves to `nested_instances[k]` directly. Returned as
///   [`RefImportSource::Instance`].
///
/// Any other shape (canon lower on the func-space side, outer aliases,
/// funcs sourced from imports, ...) surfaces as
/// [`RuntimeError::Unsupported`] with a diagnostic that pinpoints the
/// offending sort / origin combination.
#[allow(clippy::too_many_lines)]
fn resolve_component_arg_source<'a>(
    outer: &Component,
    target: SortIdx,
    nested_instances: &'a [RuntimeInstance],
    outer_imports: &BTreeMap<String, RefImportSource<'a>>,
    // Wall 11: pre-resolved FuncHandles for canon-lift args, keyed by
    // canon ordinal. Populated by the caller (which owns `&mut self`
    // and can resolve core-func targets); this free function consults
    // the map without needing engine access. When the entry is
    // present, the arg is satisfied by a direct callable — the
    // canon-lift's core-func handle plus the func type; when absent
    // (either because the caller could not resolve or because the M4
    // Wall-5 test fixtures deliberately do not materialise a core
    // func), we fall back to the trapping HostCallback stub.
    //
    // The third tuple element carries the resolved canon opts when
    // available. `None` means the outer's canon-lift used
    // memory-mode-required signatures without declaring the necessary
    // opts (or the fixture didn't materialise them at all); the shim's
    // subsequent [`try_bind_imported_func_export`] handles either case,
    // recording only the sandwich-facing handle when `canon_opts` is
    // `None`.
    canon_lift_arg_handles: &BTreeMap<
        u32,
        (
            FuncHandle,
            FuncType,
            Option<ResolvedCanonOpts>,
            Option<alloc::string::String>,
        ),
    >,
) -> Result<RefImportSource<'a>, RuntimeError> {
    match target {
        SortIdx::Func(func_idx) => {
            let entry = outer.funcs.get(func_idx.0 as usize).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "component-instantiate arg targets func #{fx} which is outside the outer \
                     func space",
                    fx = func_idx.0,
                ))
            })?;
            match entry.origin {
                Origin::Alias(alias_idx) => {
                    let inst = resolve_alias_func_arg_to_nested_instance(
                        outer,
                        alias_idx,
                        nested_instances,
                    )?;
                    Ok(RefImportSource::Instance(inst))
                }
                Origin::Canon(canon_ordinal) => {
                    // Wall 11: prefer the pre-resolved FuncHandle when
                    // the caller was able to walk the canon-lift's
                    // core-func target. On miss (e.g. the M4 Wall-5
                    // fixture that does not materialise a core func),
                    // fall back to the trapping HostCallback stub so
                    // the pre-Wall-11 fixture-shape wire stays intact.
                    if let Some((handle, func_ty, canon_opts, canon_opts_err)) =
                        canon_lift_arg_handles.get(&canon_ordinal)
                    {
                        Ok(RefImportSource::Func {
                            handle: *handle,
                            func_ty: func_ty.clone(),
                            canon_opts: *canon_opts,
                            canon_opts_err: canon_opts_err.clone(),
                        })
                    } else {
                        canon_lift_arg_host_callback(outer, func_idx.0, canon_ordinal)
                    }
                }
                other => Err(RuntimeError::Unsupported(alloc::format!(
                    "component-instantiate arg targets outer func #{fx} whose origin is \
                     {other:?} — only Alias (sibling nested-instance projection) and Canon \
                     (canon-lift arg, Wall 5) are wired",
                    fx = func_idx.0,
                ))),
            }
        }
        SortIdx::Instance(instance_idx) => {
            // Wall 10a: instance-space arg source resolution now covers
            // three origins — the M7 classic Definition, Import (route
            // through the outer's own import-satisfaction map), and
            // Alias into a sibling-instance's instance-typed export.
            let entry = outer
                .instances_by_idx
                .get(instance_idx.0 as usize)
                .ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "component-instantiate arg targets instance-space ordinal \
                         #{ord} which is outside component.instances_by_idx",
                        ord = instance_idx.0,
                    ))
                })?;
            match entry.origin {
                Origin::Definition(k) => {
                    let inst = nested_instances.get(k as usize).ok_or_else(|| {
                        RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg targets nested instance #{k} which \
                             was not yet materialised (wire-order dependency violation)"
                        ))
                    })?;
                    Ok(RefImportSource::Instance(inst))
                }
                Origin::Import(import_ordinal) => {
                    let imp = outer.imports.get(import_ordinal as usize).ok_or_else(|| {
                        RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg targets instance-space ordinal \
                                 #{ord} with Origin::Import({import_ordinal}) but the \
                                 import ordinal is outside component.imports",
                            ord = instance_idx.0,
                        ))
                    })?;
                    let import_name = imp.name.name.as_ref();
                    let src = outer_imports.get(import_name).ok_or_else(|| {
                        RuntimeError::UnsatisfiedImport {
                            name: import_name.into(),
                        }
                    })?;
                    Ok(clone_ref_import_source(src))
                }
                Origin::Alias(alias_idx) => {
                    let alias = outer.aliases.get(alias_idx as usize).ok_or_else(|| {
                        RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg targets instance-space ordinal \
                             #{ord} with Origin::Alias({alias_idx}) but the alias ordinal \
                             is outside component.aliases",
                            ord = instance_idx.0,
                        ))
                    })?;
                    let Alias::InstanceExport {
                        sort,
                        instance,
                        name,
                    } = alias
                    else {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg's instance alias must be \
                             `alias export instance` — got {alias:?}"
                        )));
                    };
                    if !matches!(sort, SortTag::Instance) {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg's instance alias projects sort \
                             {sort:?} — expected Instance"
                        )));
                    }
                    let source_nested_idx =
                        resolve_instance_ordinal_to_nested_idx(outer, *instance)?;
                    let source_inst = nested_instances.get(source_nested_idx).ok_or_else(|| {
                        RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg targets instance-space ordinal \
                                 #{ord} via alias projecting sibling nested instance \
                                 #{source_nested_idx} which was not yet materialised",
                            ord = instance_idx.0,
                        ))
                    })?;
                    let export_name = outer.strings.get(*name).ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "component-instantiate arg's instance alias name missing \
                             from the string table"
                                .into(),
                        )
                    })?;
                    let binding = source_inst.exports.get(export_name).ok_or_else(|| {
                        RuntimeError::ImportedExportMissing {
                            import_name: "instance-space arg via alias projection".into(),
                            export_name: export_name.into(),
                        }
                    })?;
                    let ExportBindingKind::Instance(inst_bind) = &binding.kind else {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg's instance alias projects export \
                             '{export_name}' from sibling nested instance \
                             #{source_nested_idx} whose binding kind is not \
                             instance-typed — cannot re-wire as an instance arg",
                        )));
                    };
                    let projected = source_inst
                        .nested_instances
                        .get(inst_bind.nested_idx)
                        .ok_or_else(|| {
                            RuntimeError::Unsupported(alloc::format!(
                                "component-instantiate arg's instance alias projects \
                                 export '{export_name}' whose bound nested_idx \
                                 #{nested_idx} is outside the source instance's own \
                                 nested_instances",
                                nested_idx = inst_bind.nested_idx,
                            ))
                        })?;
                    // Wall 4 (M7 alias follow-through, layered shim
                    // composition): `inst_bind.projection` records the
                    // chain of interface-export names the alias must
                    // walk *inside* the resolved nested instance to
                    // reach the ultimate sub-instance. The classic
                    // Wall-3 shape has an empty projection so the
                    // arg is simply the nested instance itself; the
                    // wac-composed multi-shim shape (a wasi-rs big shim
                    // hosting per-interface sub-shims via
                    // `instantiate ...` + `export ... (instance ...)`)
                    // produces a non-empty projection that must be
                    // applied before handing the source out — otherwise
                    // downstream lookups (e.g. Wall 11's Instance-arm
                    // in `synthesize_canon_lower_func`) see the wrong
                    // shim level and fail to find the projected func.
                    let deep_projected =
                        project_through_instance_chain(projected, &inst_bind.projection)?;
                    Ok(RefImportSource::Instance(deep_projected))
                }
                other => Err(RuntimeError::Unsupported(alloc::format!(
                    "component-instantiate arg targets instance-space ordinal \
                     #{ord} whose origin is {other:?} — only Definition, Import \
                     (Wall 10a) and Alias (Wall 10a) are wired",
                    ord = instance_idx.0,
                ))),
            }
        }
        SortIdx::Type(type_idx) => {
            // Wall 6: wit-bindgen 0.36's shim-component pattern
            // includes type args alongside func args, e.g.
            // `(with "import-type-pollable" (type $pollable))`. Walk
            // the outer's type-space to confirm the ordinal is in
            // bounds and pass the TypeIdx through — the nested
            // component's declared import (which must itself be
            // `ExternType::Type(_)` — enforced by validate_ref_imports)
            // consumes it as an opaque handle. No subtype check
            // against the declared TypeBound is performed here; that
            // arm is orthogonal to closing the instantiation walk.
            if outer.types_by_idx.get(type_idx.0 as usize).is_none() {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "component-instantiate arg targets type #{tix} which is outside the outer \
                     type space",
                    tix = type_idx.0,
                )));
            }
            // The ordinal is authoritative in the *outer's* type
            // space. Carry the space's length so the eventual
            // `validate_ref_imports` on the nested component can
            // bounds-check against the producer's space rather than
            // the nested consumer's unrelated `types_by_idx`.
            Ok(RefImportSource::Type {
                type_idx,
                enclosing_type_space_len: outer.types_by_idx.len(),
            })
        }
        _ => Err(RuntimeError::Unsupported(alloc::format!(
            "component-instantiate arg targets sort {target:?} — only Func / Instance / Type \
             are wired at M7"
        ))),
    }
}

/// Walk an `Alias::InstanceExport { sort: Func, ... }` component-arg
/// entry back to the sibling nested [`RuntimeInstance`] the projected
/// func came from. Extracted so the alias branch of
/// [`resolve_component_arg_source`] can share the walk with a later
/// caller if one appears.
fn resolve_alias_func_arg_to_nested_instance<'a>(
    outer: &Component,
    alias_idx: u32,
    nested_instances: &'a [RuntimeInstance],
) -> Result<&'a RuntimeInstance, RuntimeError> {
    let alias = outer.aliases.get(alias_idx as usize).ok_or_else(|| {
        RuntimeError::Unsupported(
            "component-instantiate arg's func alias index is outside the alias space".into(),
        )
    })?;
    let (sort, instance) = match alias {
        Alias::InstanceExport { sort, instance, .. } => (*sort, *instance),
        _ => {
            return Err(RuntimeError::Unsupported(
                "component-instantiate arg's func alias is not an \
                 `alias export instance` projection"
                    .into(),
            ));
        }
    };
    if !matches!(sort, SortTag::Func) {
        return Err(RuntimeError::Unsupported(alloc::format!(
            "component-instantiate arg's func alias projects sort {sort:?} — expected Func"
        )));
    }
    let nested_idx = resolve_instance_ordinal_to_nested_idx(outer, instance)?;
    nested_instances.get(nested_idx).ok_or_else(|| {
        RuntimeError::Unsupported(alloc::format!(
            "component-instantiate arg targets nested instance #{nested_idx} which was \
             not yet materialised (wire-order dependency violation)"
        ))
    })
}

/// Wall 5: build a [`RefImportSource::HostCallback`] stub that
/// satisfies a nested-component's func-typed import when the outer
/// component passes in a canon-lifted func (`funcs[K].origin =
/// Origin::Canon(_)` pointing at a `Canon::Lift`).
///
/// The dispatch traps with a wire-clean diagnostic if invoked — every
/// wit-bindgen 0.36 shim-component seen so far re-exports the passed
/// func without calling it during instantiation, so a real invocation
/// only reaches this stub if a later call path drives the shim's
/// export through the arg. Wiring that call path is a separate wall.
fn canon_lift_arg_host_callback<'a>(
    outer: &Component,
    func_idx: u32,
    canon_ordinal: u32,
) -> Result<RefImportSource<'a>, RuntimeError> {
    let canon_entry = outer.canon.get(canon_ordinal as usize).ok_or_else(|| {
        RuntimeError::Unsupported(alloc::format!(
            "component-instantiate arg targets outer func #{func_idx} whose Origin::Canon \
             ordinal #{canon_ordinal} is outside the canon space",
        ))
    })?;
    match canon_entry {
        Canon::Lift { .. } => {}
        _ => {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "component-instantiate arg targets outer func #{func_idx} whose canon \
                 ordinal #{canon_ordinal} is not a `canon lift` entry — only Lift is a \
                 legal producer of a component-level func (Lower / Resource* / Deferred \
                 belong to the core-func or resource spaces)"
            )));
        }
    }
    let diag_owned = alloc::format!(
        "canon-lift arg wire not yet materialised: outer func #{func_idx} (canon-lift \
         ordinal #{canon_ordinal}) was accepted at instantiate time as a stub \
         HostCallback so the shim-component pattern re-exports it cleanly, but the \
         actual invocation path through the canon-lift's core-func target is Wall N+1"
    );
    let dispatch: HostCallbackDispatch = alloc::sync::Arc::new(
        move |_func_idx_in_iface: u32,
              _args: &[ComponentValue]|
              -> Result<Vec<ComponentValue>, RuntimeError> {
            Err(RuntimeError::Unsupported(diag_owned.clone()))
        },
    );
    Ok(RefImportSource::HostCallback {
        provider_id: HostProviderId(u32::MAX),
        num_funcs: 1,
        dispatch,
        memory: None,
        // Wall 11: this stub is not backed by a wire-declared
        // provider interface — the canon-lift-arg is a single func
        // handed directly through the sandwich, so subset/full
        // translation does not apply. Empty list disables the
        // translation path in `synthesize_canon_lower_func`.
        provider_func_names: alloc::sync::Arc::new(Vec::new()),
    })
}

/// Wall 10a helper — non-consuming clone of a [`RefImportSource`].
///
/// [`RefImportSource::Instance`] wraps a `&'a RuntimeInstance` which is
/// `Copy`; [`RefImportSource::HostCallback`] wraps an `Arc`-backed
/// dispatcher which clones cheaply; [`RefImportSource::Type`] wraps a
/// `TypeIdx` which is `Copy`. Used when the outer's own import table
/// backs a nested-component instantiate arg (Origin::Import routing
/// under composition).
fn clone_ref_import_source<'a>(src: &RefImportSource<'a>) -> RefImportSource<'a> {
    match src {
        RefImportSource::Instance(inst) => RefImportSource::Instance(inst),
        RefImportSource::HostCallback {
            provider_id,
            num_funcs,
            dispatch,
            memory,
            provider_func_names,
        } => RefImportSource::HostCallback {
            provider_id: *provider_id,
            num_funcs: *num_funcs,
            dispatch: alloc::sync::Arc::clone(dispatch),
            memory: memory.clone(),
            provider_func_names: alloc::sync::Arc::clone(provider_func_names),
        },
        RefImportSource::Type {
            type_idx,
            enclosing_type_space_len,
        } => RefImportSource::Type {
            type_idx: *type_idx,
            enclosing_type_space_len: *enclosing_type_space_len,
        },
        RefImportSource::Func {
            handle,
            func_ty,
            canon_opts,
            canon_opts_err,
        } => RefImportSource::Func {
            handle: *handle,
            func_ty: func_ty.clone(),
            canon_opts: *canon_opts,
            canon_opts_err: canon_opts_err.clone(),
        },
    }
}

/// Wall 3 (M7 alias-space follow-through): the outer component's
/// instance-space may address a nested instance either directly (a
/// definition slot) or via one or more `alias export instance` hops
/// through a sibling nested instance's own instance-typed exports.
/// [`NestedInstancePath`] carries both shapes uniformly: a
/// [`Self::nested_idx`] into the outer's own
/// [`RuntimeInstance::nested_instances`] plus a [`Self::projection`]
/// chain of interface-export names to follow *inside* that sibling to
/// reach the ultimately-projected instance.
///
/// An empty projection means the ordinal resolved to a direct
/// definition slot — the classic pre-Wall-3 shape.
#[derive(Debug, Clone)]
struct NestedInstancePath {
    /// Slot in the outer's [`RuntimeInstance::nested_instances`]. When
    /// [`Self::projection`] is empty this is the ordinal of the
    /// aliased-through target; when non-empty this is the ordinal of
    /// the sibling that roots the projection chain.
    nested_idx: usize,
    /// Chain of interface-export names to follow through
    /// instance-typed exports on `nested_instances[nested_idx]`. The
    /// first name is projected first; each subsequent name is projected
    /// off the previous step's resolved sub-instance. Empty for direct
    /// (non-aliased) resolution.
    projection: Vec<String>,
}

/// Translate a raw ordinal into `Component::instances_by_idx` to the
/// matching position in `RuntimeInstance::nested_instances`, following
/// `alias export instance` hops when the ordinal was introduced by an
/// alias entry (Wall 3, M7 follow-through).
///
/// A component-instance-space entry with `Origin::Definition(k)` maps
/// directly to `nested_instances[k]`. A slot with `Origin::Alias(k)`
/// whose alias is `Alias::InstanceExport { sort: Instance, instance,
/// name }` recursively resolves `instance` and appends `name` to the
/// projection chain (the sibling's instance-typed export the alias
/// picks out). Other origins — including outer-alias forms and non-
/// `Instance` sort tags — surface as [`RuntimeError::Unsupported`].
fn resolve_instance_ordinal_to_nested_path(
    outer: &Component,
    instance_ordinal: u32,
) -> Result<NestedInstancePath, RuntimeError> {
    let entry = outer
        .instances_by_idx
        .get(instance_ordinal as usize)
        .ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "instance-space ordinal #{instance_ordinal} is outside \
                 component.instances_by_idx"
            ))
        })?;
    match entry.origin {
        Origin::Definition(k) => Ok(NestedInstancePath {
            nested_idx: k as usize,
            projection: Vec::new(),
        }),
        Origin::Alias(alias_idx) => {
            let alias = outer.aliases.get(alias_idx as usize).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "instance-space ordinal #{instance_ordinal} has Origin::Alias({alias_idx}) \
                     but the alias ordinal is outside component.aliases"
                ))
            })?;
            let (sort, inner_instance, name_id) = match alias {
                Alias::InstanceExport {
                    sort,
                    instance,
                    name,
                } => (*sort, *instance, *name),
                Alias::CoreInstanceExport { .. } => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "instance-space ordinal #{instance_ordinal} aliases through a \
                         `core-instance` export — a component-level instance can only be \
                         introduced by `alias export instance` on a component instance"
                    )));
                }
                Alias::Outer { .. } => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "instance-space ordinal #{instance_ordinal} aliases through `alias \
                         outer` — outer-alias projection of a component instance is not wired \
                         at M7 (only `alias export instance` chains through sibling nested \
                         instances are handled)"
                    )));
                }
            };
            if !matches!(sort, SortTag::Instance) {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "instance-space ordinal #{instance_ordinal}'s `alias export instance` \
                     projects sort {sort:?} — expected Instance"
                )));
            }
            let name_str = outer.strings.get(name_id).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "instance-space ordinal #{instance_ordinal} aliases a projection whose \
                     name is missing from the string table"
                ))
            })?;
            let mut inner = resolve_instance_ordinal_to_nested_path(outer, inner_instance)?;
            inner.projection.push(name_str.into());
            Ok(inner)
        }
        other => Err(RuntimeError::Unsupported(alloc::format!(
            "instance-space ordinal #{instance_ordinal} has origin {other:?} — only \
             Definition (via ComponentInstance::Instantiate) and Alias (`alias export \
             instance` chains through sibling nested instances) are wired at M7"
        ))),
    }
}

/// Translate a raw ordinal into `Component::instances_by_idx` to the
/// matching position in `RuntimeInstance::nested_instances`. Both
/// vectors preserve wire order; a component-instance-space entry with
/// `Origin::Definition(k)` maps to `nested_instances[k]`. Alias
/// entries that resolve to a chain (`alias export instance` picking a
/// sub-instance out of a sibling's exports) refuse here because a
/// bare `usize` cannot carry the projection chain — callers that need
/// aliased-instance support go through
/// [`resolve_instance_ordinal_to_nested_path`] directly and interpret
/// the projection.
fn resolve_instance_ordinal_to_nested_idx(
    outer: &Component,
    instance_ordinal: u32,
) -> Result<usize, RuntimeError> {
    let path = resolve_instance_ordinal_to_nested_path(outer, instance_ordinal)?;
    if !path.projection.is_empty() {
        return Err(RuntimeError::Unsupported(alloc::format!(
            "instance-space ordinal #{instance_ordinal} resolves to an aliased sub-instance \
             chain (projection depth {depth}) — this caller only accepts direct nested \
             ordinals; the path-aware caller ({fn_name}) must be used instead",
            depth = path.projection.len(),
            fn_name = "resolve_instance_ordinal_to_nested_path",
        )));
    }
    Ok(path.nested_idx)
}

/// Wall 4 (layered wac shim projection): given a starting
/// [`RuntimeInstance`] and a chain of interface-export names, walk
/// through the instance's own instance-typed re-exports so the
/// caller receives the ultimate sub-instance the projection chain
/// names.
///
/// At each step the current instance's `exports[step]` must be
/// [`ExportBindingKind::Instance`]; the walk descends into
/// `nested_instances[inst_bind.nested_idx]` and then recursively
/// applies that binding's own `projection` chain before moving to
/// the next step from the caller's chain. This composes the classic
/// Wall-3 pattern (a sibling's own aliased instance-typed export)
/// with the multi-shim wac composition (a big shim aliasing per-
/// interface sub-shims via `alias export instance` chains).
///
/// An empty starting projection returns `start` unchanged — the
/// classic non-aliased-through-a-sibling shape needs no walk.
fn project_through_instance_chain<'a>(
    start: &'a RuntimeInstance,
    projection: &[String],
) -> Result<&'a RuntimeInstance, RuntimeError> {
    let mut current = start;
    for step in projection {
        let binding = current.exports.get(step).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "instance projection step '{step}' is not present on the source \
                 instance's export map — the projection chain recorded at bind time \
                 no longer matches the source's actual exports"
            ))
        })?;
        let ExportBindingKind::Instance(inst_bind) = &binding.kind else {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "instance projection step '{step}' resolves to an export whose \
                 binding kind is not Instance — only instance-typed re-exports can \
                 carry a projection chain"
            )));
        };
        let next = current.nested_instances.get(inst_bind.nested_idx).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "instance projection step '{step}' targets nested-instance ordinal \
                 #{nested_idx} which is outside the source's nested_instances",
                nested_idx = inst_bind.nested_idx,
            ))
        })?;
        current = project_through_instance_chain(next, &inst_bind.projection)?;
    }
    Ok(current)
}

fn feature_label(f: wasmcm_ir::Feature) -> &'static str {
    match f {
        wasmcm_ir::Feature::Async => "async component-model features at M4",
        // Kept for symmetry / future callers even though `Feature::Stream`
        // is no longer in the eager refuse-set at instantiate time as
        // of M12d (2026-07-26). Streams tier A dispatches through the
        // `Canon::Stream*` arms of `synthesize_canon_lower_func`.
        wasmcm_ir::Feature::Stream => "component-model streams at M4",
        wasmcm_ir::Feature::Future => "component-model futures at M4",
        wasmcm_ir::Feature::ErrorContext => "component-model error-context at M4",
        wasmcm_ir::Feature::Threads => "component-model threads at M4",
        wasmcm_ir::Feature::SharedThreads => "component-model shared-everything threads at M4",
        wasmcm_ir::Feature::Values => "component-model value section at M4",
        wasmcm_ir::Feature::MapType => "component-model map<K,V> type at M4",
        wasmcm_ir::Feature::FixedLengthList => "component-model fixed-length list at M4",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m12d_pack_stream_result_layout_low4_status_high28_count() {
        // Status in low 4 bits — COMPLETED (0), CLOSED (1), BLOCKED
        // (2), CANCELLED (3).  Zero-count clean.
        assert_eq!(pack_stream_result(0, stream_status::COMPLETED), 0);
        assert_eq!(pack_stream_result(0, stream_status::CLOSED), 1);
        assert_eq!(pack_stream_result(0, stream_status::BLOCKED), 2);
        assert_eq!(pack_stream_result(0, stream_status::CANCELLED), 3);
        // Count is bit-shifted 4 up.  count=1 lands at bit 4.
        assert_eq!(pack_stream_result(1, stream_status::COMPLETED), 1 << 4);
        // {count=42, status=CLOSED} → (42<<4) | 1.
        #[allow(clippy::cast_possible_wrap)]
        let expected = ((42u32 << 4) | 1) as i32;
        assert_eq!(pack_stream_result(42, stream_status::CLOSED), expected);
        // Status field masks to 4 bits so a caller passing 0xFF only
        // sets the low nibble.
        assert_eq!(pack_stream_result(0, 0xFF), 0x0F);
    }

    #[test]
    fn m12d_pack_stream_result_clamps_count_at_28_bits() {
        // 28-bit ceiling: values above 2^28-1 saturate rather than
        // wrap into the status nibble.  Guards the invariant that a
        // count-shift never corrupts the status word.
        let max_count = (1u32 << 28) - 1;
        let w = pack_stream_result(max_count, stream_status::COMPLETED);
        #[allow(clippy::cast_possible_wrap)]
        let expected_max = (max_count << 4) as i32;
        assert_eq!(w, expected_max);
        // Above ceiling — same output, does not spill into status.
        let over = pack_stream_result(u32::MAX, stream_status::COMPLETED);
        assert_eq!(over, w);
        // Status stays clean even at max count.
        let w = pack_stream_result(max_count, stream_status::CLOSED);
        assert_eq!(w & 0x0F, 1);
        #[allow(clippy::cast_sign_loss)]
        let count_out = (w as u32) >> 4;
        assert_eq!(count_out, max_count);
    }

    #[test]
    fn m12d_stream_table_pack_unpack_round_trip() {
        for slot in [0usize, 1, 42, 1_000_000] {
            for is_writer in [false, true] {
                let raw = StreamTable::pack(slot, is_writer);
                let (s2, w2) = StreamTable::unpack(raw);
                assert_eq!(s2, slot);
                assert_eq!(w2, is_writer);
            }
        }
    }

    #[test]
    fn m12d_stream_table_observe_read_emptyclosed_after_writer_drop() {
        let mut t = StreamTable::default();
        let (r, w) = t.allocate(TypeIdx(0));
        // Empty + writer alive → EmptyOpen.
        assert_eq!(t.observe_read(r).unwrap(), StreamReadObs::EmptyOpen);
        t.drop_end(w, false).unwrap();
        // Empty + writer dropped → EmptyClosed.
        assert_eq!(t.observe_read(r).unwrap(), StreamReadObs::EmptyClosed);
    }

    #[test]
    fn m12d_stream_table_observe_write_bufferfull_at_capacity() {
        let mut t = StreamTable::default();
        let (_r, w) = t.allocate_with_capacity(TypeIdx(0), 2);
        // Free = 2.
        assert_eq!(t.observe_write(w).unwrap(), StreamWriteObs::Capacity(2));
        t.push(w, [ComponentValue::U8(1), ComponentValue::U8(2)]).unwrap();
        // Full.
        assert_eq!(t.observe_write(w).unwrap(), StreamWriteObs::BufferFull);
    }

    #[test]
    fn feature_label_covers_every_deferred_arm() {
        let all = [
            wasmcm_ir::Feature::Async,
            wasmcm_ir::Feature::Stream,
            wasmcm_ir::Feature::Future,
            wasmcm_ir::Feature::ErrorContext,
            wasmcm_ir::Feature::Threads,
            wasmcm_ir::Feature::SharedThreads,
            wasmcm_ir::Feature::Values,
            wasmcm_ir::Feature::MapType,
            wasmcm_ir::Feature::FixedLengthList,
        ];
        for f in all {
            let s = feature_label(f);
            assert!(!s.is_empty());
            assert!(s.contains("M4"), "diagnostic {s:?} must anchor on M4");
        }
    }

    #[test]
    fn is_scalar_prim_admits_the_twelve_scalar_arms() {
        for p in [
            PrimValType::Bool,
            PrimValType::S8,
            PrimValType::U8,
            PrimValType::S16,
            PrimValType::U16,
            PrimValType::S32,
            PrimValType::U32,
            PrimValType::S64,
            PrimValType::U64,
            PrimValType::F32,
            PrimValType::F64,
            PrimValType::Char,
        ] {
            assert!(is_scalar_prim(p), "{p:?} is a scalar");
        }
        for p in [PrimValType::String, PrimValType::ErrorContext] {
            assert!(!is_scalar_prim(p), "{p:?} is NOT a scalar");
        }
    }

    #[test]
    fn signature_cache_extracts_scalar_shape() {
        use alloc::boxed::Box;
        let mut strings = wasmcm_ir::StringTable::new();
        let a = strings.intern("a");
        let b = strings.intern("b");
        let ty = wasmcm_ir::FuncType {
            params: Box::from([
                (a, ValType::Prim(PrimValType::U32)),
                (b, ValType::Prim(PrimValType::F64)),
            ]),
            result: Some(ValType::Prim(PrimValType::Bool)),
            is_async: false,
        };
        let sig = SignatureCache::from_func_type(&ty);
        assert_eq!(sig.params.len(), 2);
        assert!(matches!(sig.params[0], ParamSlot::Scalar(PrimValType::U32)));
        assert!(matches!(sig.params[1], ParamSlot::Scalar(PrimValType::F64)));
        assert!(matches!(sig.result, ResultSlot::Scalar(PrimValType::Bool)));
    }

    #[test]
    fn signature_cache_records_non_scalar_reason() {
        use alloc::boxed::Box;
        let mut strings = wasmcm_ir::StringTable::new();
        let a = strings.intern("s");
        let ty = wasmcm_ir::FuncType {
            params: Box::from([(a, ValType::Prim(PrimValType::String))]),
            result: None,
            is_async: false,
        };
        let sig = SignatureCache::from_func_type(&ty);
        assert!(matches!(
            sig.params[0],
            ParamSlot::NonScalar { kind: "string" }
        ));
        assert!(matches!(sig.result, ResultSlot::None));
    }

    /// M3 review P0 #6 regression: for a scalar-only signature, the
    /// flat-param count is exactly the number of params (each u32
    /// flattens to one i32 slot) so 17 u32 params yield 17 flat slots —
    /// one above `MAX_FLAT_PARAMS`. The bind-time check inside
    /// `resolve_canon_opts` refuses when this threshold is exceeded
    /// without a `(memory)/(realloc)` canon opt. This unit test pins
    /// the flat-count math the check consumes; the end-to-end bind
    /// path is not exercised here because it would require a full
    /// synthetic component (17 params + canon lift + core func alias +
    /// core instance), which is out of scope for a P0 fix regression
    /// test.
    #[test]
    fn scalar_seventeen_params_exceed_max_flat_params_cap() {
        use alloc::boxed::Box;
        let mut strings = wasmcm_ir::StringTable::new();
        let mut names = Vec::new();
        for i in 0..17 {
            names.push((
                strings.intern(&alloc::format!("p{i}")),
                ValType::Prim(PrimValType::U32),
            ));
        }
        let ty = wasmcm_ir::FuncType {
            params: Box::from(names.as_slice()),
            result: None,
            is_async: false,
        };
        // `SignatureCache` says the whole signature is scalar-only.
        let sig = SignatureCache::from_func_type(&ty);
        assert_eq!(sig.params.len(), 17);
        assert!(sig
            .params
            .iter()
            .all(|s| matches!(s, ParamSlot::Scalar(PrimValType::U32))));

        // The flat-slot count that `resolve_canon_opts` computes is
        // exactly `params.len()` for a scalar-only u32 signature (each
        // u32 flattens to one i32 slot); confirm it crosses the cap.
        let flat_count = sig.params.len();
        assert!(
            flat_count > wasmcm_canonical::MAX_FLAT_PARAMS,
            "17 flat slots must exceed MAX_FLAT_PARAMS ({})",
            wasmcm_canonical::MAX_FLAT_PARAMS,
        );
        // Also confirm 16 params sits at the boundary and does NOT
        // trip the check.
        assert_eq!(
            sig.params.len() - 1,
            wasmcm_canonical::MAX_FLAT_PARAMS,
            "sanity: 16 flat slots equals the cap"
        );
    }

    // -----------------------------------------------------------------
    // M12b — Futures tier A internal state-machine tests
    //
    // These tests exercise [`FutureTable`] directly so the tier-A
    // invariants (resolve-then-read, single-shot write, both-ends-
    // dropped-releases-slot, cancel-is-a-no-op) can be pinned without
    // scaffolding a full `RuntimeInstance` (which requires a synthetic
    // component + engine and dominates the test cost). The public
    // `RuntimeInstance::future_*` API is a lock+delegate wrapper; the
    // state machine below IS the behaviour it exposes.
    // -----------------------------------------------------------------

    #[test]
    fn m12b_pack_unpack_round_trips_across_the_slot_range() {
        for slot in [0usize, 1, 2, 42, 0x7FFF_FFFE] {
            for is_writer in [false, true] {
                let raw = FutureTable::pack(slot, is_writer);
                let (s, w) = FutureTable::unpack(raw);
                assert_eq!(s, slot);
                assert_eq!(w, is_writer);
            }
        }
    }

    #[test]
    fn m12b_allocate_returns_distinct_reader_and_writer_handles() {
        let mut t = FutureTable::default();
        let (r, w) = t.allocate(TypeIdx(7));
        // Reader has low bit clear; writer has low bit set. Slot
        // index is the same for both.
        assert_eq!(r & 1, 0);
        assert_eq!(w & 1, 1);
        assert_eq!(r >> 1, w >> 1);
        assert_eq!(t.live_count(), 1);
    }

    #[test]
    fn m12b_resolve_then_read_round_trip_returns_the_value() {
        let mut t = FutureTable::default();
        let (r, w) = t.allocate(TypeIdx(0));
        t.write(w, ComponentValue::U32(42)).expect("first write is single-shot ok");
        let out = t.read(r).expect("resolved slot reads clean");
        assert!(matches!(out, ComponentValue::U32(42)));
    }

    #[test]
    fn m12b_read_on_pending_traps_with_read_pending_and_leaves_slot_intact() {
        let mut t = FutureTable::default();
        let (r, w) = t.allocate(TypeIdx(0));
        let err = t.read(r).expect_err("pending read must fail");
        assert!(matches!(err, FutureError::ReadPending));
        // The failed read must not have consumed the slot — a
        // subsequent write + read still succeeds.
        t.write(w, ComponentValue::S64(-1)).expect("post-failed-read write ok");
        let out = t.read(r).expect("post-resolve read ok");
        assert!(matches!(out, ComponentValue::S64(-1)));
    }

    #[test]
    fn m12b_double_write_traps_with_already_resolved() {
        let mut t = FutureTable::default();
        let (_r, w) = t.allocate(TypeIdx(0));
        t.write(w, ComponentValue::Bool(true)).expect("first write ok");
        let err = t.write(w, ComponentValue::Bool(false)).expect_err("second write must fail");
        assert!(matches!(err, FutureError::AlreadyResolved));
    }

    #[test]
    fn m12b_double_read_after_consume_traps_with_already_consumed() {
        let mut t = FutureTable::default();
        let (r, w) = t.allocate(TypeIdx(0));
        t.write(w, ComponentValue::U8(9)).unwrap();
        let _ = t.read(r).unwrap();
        let err = t.read(r).expect_err("second read must fail");
        assert!(matches!(err, FutureError::AlreadyConsumed));
    }

    #[test]
    fn m12b_drop_both_ends_retires_slot_and_stale_handle_fires_on_reuse() {
        let mut t = FutureTable::default();
        let (r, w) = t.allocate(TypeIdx(3));
        assert_eq!(t.live_count(), 1);
        t.drop_end(r, true).expect("drop reader ok");
        // Slot still live — writable end has not dropped.
        assert_eq!(t.live_count(), 1);
        t.drop_end(w, false).expect("drop writer ok");
        // Both ends gone — slot retired.
        assert_eq!(t.live_count(), 0);
        // The ordinal is grow-only; the read raw still names the
        // now-`None` slot, which trips `StaleHandle`.
        let err = t.read(r).expect_err("post-retire read must fail");
        assert!(matches!(err, FutureError::StaleHandle { .. }));
    }

    #[test]
    fn m12b_double_drop_of_the_same_end_traps_end_already_dropped() {
        let mut t = FutureTable::default();
        let (r, _w) = t.allocate(TypeIdx(0));
        t.drop_end(r, true).expect("first drop ok");
        let err = t.drop_end(r, true).expect_err("second drop must fail");
        assert!(matches!(
            err,
            FutureError::EndAlreadyDropped { readable: true } | FutureError::StaleHandle { .. }
        ));
    }

    #[test]
    fn m12b_wrong_end_used_for_write_fails() {
        let mut t = FutureTable::default();
        let (r, _w) = t.allocate(TypeIdx(0));
        // Writing on the *reader* handle must fail — the low bit is
        // clear so the table refuses.
        let err = t.write(r, ComponentValue::U32(1)).expect_err("reader-side write must fail");
        assert!(matches!(
            err,
            FutureError::EndAlreadyDropped { readable: false }
        ));
    }

    #[test]
    fn m12b_wrong_end_used_for_read_fails() {
        let mut t = FutureTable::default();
        let (_r, w) = t.allocate(TypeIdx(0));
        // Reading on the *writer* handle must fail.
        let err = t.read(w).expect_err("writer-side read must fail");
        assert!(matches!(
            err,
            FutureError::EndAlreadyDropped { readable: true }
        ));
    }

    #[test]
    fn m12b_cancel_is_a_no_op_on_any_live_slot() {
        let mut t = FutureTable::default();
        let (r, w) = t.allocate(TypeIdx(0));
        // Pending: cancel succeeds without changing state.
        t.cancel(r).expect("cancel on pending reader ok");
        t.cancel(w).expect("cancel on pending writer ok");
        // Resolved: cancel still succeeds.
        t.write(w, ComponentValue::F32(1.5)).unwrap();
        t.cancel(r).expect("cancel on resolved reader ok");
        // Consumed: cancel still succeeds.
        let _ = t.read(r).unwrap();
        t.cancel(r).expect("cancel on consumed reader ok");
    }

    #[test]
    fn m12b_cancel_on_stale_slot_traps_stale_handle() {
        let mut t = FutureTable::default();
        let (r, w) = t.allocate(TypeIdx(0));
        t.drop_end(r, true).unwrap();
        t.drop_end(w, false).unwrap();
        let err = t.cancel(r).expect_err("cancel on retired slot must fail");
        assert!(matches!(err, FutureError::StaleHandle { .. }));
    }

    #[test]
    fn m12b_stale_handle_before_any_allocation_trips_stale_handle() {
        let mut t = FutureTable::default();
        // Reader handle for a slot that was never allocated.
        let raw = FutureTable::pack(99, false);
        assert!(matches!(t.read(raw), Err(FutureError::StaleHandle { .. })));
        assert!(matches!(
            t.write(FutureTable::pack(99, true), ComponentValue::U32(0)),
            Err(FutureError::StaleHandle { .. }),
        ));
    }

    // -----------------------------------------------------------------
    // M12e-alpha — WaitableSetTable state-machine unit tests.
    //
    // These pin the invariants the trampolines rely on. Integration
    // through the public `RuntimeInstance` API lives in
    // `tests/m12e_waitables_alpha.rs`.
    // -----------------------------------------------------------------

    #[test]
    fn m12e_alpha_allocate_returns_distinct_handles_starting_from_zero() {
        let mut t = WaitableSetTable::default();
        let h0 = t.allocate();
        let h1 = t.allocate();
        let h2 = t.allocate();
        assert_eq!(h0, 0);
        assert_eq!(h1, 1);
        assert_eq!(h2, 2);
        assert_eq!(t.live_count(), 3);
    }

    #[test]
    fn m12e_alpha_join_and_joined_count_track_insertion_order() {
        let mut t = WaitableSetTable::default();
        let s = t.allocate();
        t.join(s, 0xDEAD_BEEF).unwrap();
        t.join(s, 0xCAFE_F00D).unwrap();
        t.join(s, 0x1234_5678).unwrap();
        assert_eq!(t.joined_count(s).unwrap(), 3);
        // Insertion order preserved.
        assert_eq!(
            t.slots[s as usize].as_ref().unwrap().waitables,
            alloc::vec![0xDEAD_BEEF, 0xCAFE_F00D, 0x1234_5678],
        );
    }

    #[test]
    fn m12e_alpha_join_on_stale_set_trips_join_on_stale_set() {
        let mut t = WaitableSetTable::default();
        // No allocation — handle 0 is stale.
        let err = t.join(0, 42).expect_err("join on stale set must fail");
        assert!(matches!(err, WaitableSetError::JoinOnStaleSet { raw: 0 }));
    }

    #[test]
    fn m12e_alpha_poll_returns_none_unconditionally_for_live_set() {
        let mut t = WaitableSetTable::default();
        let s = t.allocate();
        // Empty set: NONE.
        assert!(matches!(t.poll(s), Ok(None)));
        // Non-empty set: still NONE (no wake-side wired in alpha).
        t.join(s, 0xDEAD_BEEF).unwrap();
        t.join(s, 0xCAFE_F00D).unwrap();
        assert!(matches!(t.poll(s), Ok(None)));
    }

    #[test]
    fn m12e_alpha_poll_on_stale_set_trips_stale_handle() {
        let t = WaitableSetTable::default();
        let err = t.poll(0).expect_err("poll on stale set must fail");
        assert!(matches!(err, WaitableSetError::StaleHandle { raw: 0 }));
    }

    #[test]
    fn m12e_alpha_wait_always_traps_with_wait_requires_scheduler_on_live_set() {
        let mut t = WaitableSetTable::default();
        let s = t.allocate();
        let err = t.wait(s).expect_err("alpha wait must trap");
        match err {
            WaitableSetError::WaitRequiresScheduler => {}
            other => panic!("expected WaitRequiresScheduler, got {other:?}"),
        }
        // Non-empty set: same trap.
        t.join(s, 0xDEAD_BEEF).unwrap();
        assert!(matches!(t.wait(s), Err(WaitableSetError::WaitRequiresScheduler)));
    }

    #[test]
    fn m12e_alpha_wait_on_stale_set_trips_stale_handle_before_scheduler_trap() {
        let t = WaitableSetTable::default();
        let err = t.wait(0).expect_err("wait on stale set must fail");
        assert!(matches!(err, WaitableSetError::StaleHandle { raw: 0 }));
    }

    #[test]
    fn m12e_alpha_drop_empty_set_retires_slot_and_stale_handle_fires_on_reuse() {
        let mut t = WaitableSetTable::default();
        let s = t.allocate();
        assert_eq!(t.live_count(), 1);
        t.drop_set(s).expect("drop empty ok");
        assert_eq!(t.live_count(), 0);
        // Second drop trips StaleHandle (grow-only — no ordinal reuse).
        assert!(matches!(
            t.drop_set(s),
            Err(WaitableSetError::StaleHandle { .. }),
        ));
    }

    #[test]
    fn m12e_alpha_drop_non_empty_set_refuses_and_leaves_slot_intact() {
        let mut t = WaitableSetTable::default();
        let s = t.allocate();
        t.join(s, 0xDEAD_BEEF).unwrap();
        t.join(s, 0xCAFE_F00D).unwrap();
        let err = t.drop_set(s).expect_err("alpha refuses non-empty drop");
        match err {
            WaitableSetError::DropNonEmpty { raw, len } => {
                assert_eq!(raw, s);
                assert_eq!(len, 2);
            }
            other => panic!("expected DropNonEmpty, got {other:?}"),
        }
        // Slot still live.
        assert_eq!(t.live_count(), 1);
        assert_eq!(t.joined_count(s).unwrap(), 2);
    }

    #[test]
    fn m12e_alpha_multiple_sets_track_independent_state() {
        let mut t = WaitableSetTable::default();
        let a = t.allocate();
        let b = t.allocate();
        let c = t.allocate();
        t.join(a, 100).unwrap();
        t.join(a, 101).unwrap();
        t.join(b, 200).unwrap();
        // c: empty.
        assert_eq!(t.joined_count(a).unwrap(), 2);
        assert_eq!(t.joined_count(b).unwrap(), 1);
        assert_eq!(t.joined_count(c).unwrap(), 0);
        // Drop c: retires; a + b still live.
        t.drop_set(c).unwrap();
        assert_eq!(t.live_count(), 2);
        // Drop the joined ones now (after clearing): the alpha refuses
        // non-empty drop, so simulating the "guest detached first"
        // shape requires draining.  We test the refusal path only.
        assert!(matches!(
            t.drop_set(a),
            Err(WaitableSetError::DropNonEmpty { .. }),
        ));
    }

    // -----------------------------------------------------------------
    // M12e-alpha — event-code constant sanity. Pinned so a scheduler
    // beta cannot silently renumber them.
    // -----------------------------------------------------------------
    #[test]
    fn m12e_alpha_event_codes_match_cm_canonical_abi() {
        assert_eq!(waitable_event::NONE, 0);
        assert_eq!(waitable_event::SUBTASK_RETURNED, 1);
        assert_eq!(waitable_event::STREAM_READ, 2);
        assert_eq!(waitable_event::FUTURE_READ, 3);
    }

    // -----------------------------------------------------------------
    // M12c — Async-task minimal internal state-machine tests
    //
    // Same rationale as the M12b block above: exercise
    // [`AsyncTaskTable`] directly so the single-task invariants
    // (task.return single-capture, context zero-init, backpressure
    // saturating arithmetic) pin without scaffolding a full
    // `RuntimeInstance`.  The public `RuntimeInstance::*` methods are
    // lock+delegate wrappers over the state machine below.
    // -----------------------------------------------------------------

    #[test]
    fn m12c_context_slot_unset_reads_back_zero() {
        let t = AsyncTaskTable::default();
        assert_eq!(t.get_context(0), 0);
        assert_eq!(t.get_context(42), 0);
        assert_eq!(t.get_context(u32::MAX), 0);
    }

    #[test]
    fn m12c_context_slot_set_then_get_round_trips_for_both_widths() {
        let mut t = AsyncTaskTable::default();
        // i32-shaped: high bits zero.
        t.set_context(0, u64::from(0xDEAD_BEEFu32));
        assert_eq!(t.get_context(0), u64::from(0xDEAD_BEEFu32));
        // i64-shaped: full width.
        t.set_context(1, 0x0123_4567_89AB_CDEFu64);
        assert_eq!(t.get_context(1), 0x0123_4567_89AB_CDEFu64);
        // A gap in slot ordinals reads back zero.
        assert_eq!(t.get_context(2), 0);
    }

    #[test]
    fn m12c_context_slot_overwrite_replaces_the_prior_value() {
        let mut t = AsyncTaskTable::default();
        t.set_context(3, 100);
        t.set_context(3, 200);
        assert_eq!(t.get_context(3), 200);
    }

    #[test]
    fn m12c_backpressure_inc_dec_saturate_at_the_bounds() {
        let mut t = AsyncTaskTable::default();
        assert_eq!(t.backpressure_count(), 0);
        // Decrement at zero is a benign no-op — CM counter is
        // unsigned; over-decrement in single-task mode is a race.
        t.backpressure_dec();
        assert_eq!(t.backpressure_count(), 0);
        t.backpressure_inc();
        t.backpressure_inc();
        t.backpressure_inc();
        assert_eq!(t.backpressure_count(), 3);
        t.backpressure_dec();
        assert_eq!(t.backpressure_count(), 2);
    }

    #[test]
    fn m12c_task_return_captures_and_take_clears() {
        let mut t = AsyncTaskTable::default();
        assert!(!t.task_return_completed());
        assert!(t.take_return_value().is_none());
        t.set_return_value(ComponentValue::U32(0x1234)).expect("first capture ok");
        assert!(t.task_return_completed());
        let out = t.take_return_value().expect("take after capture ok");
        assert!(matches!(out, ComponentValue::U32(0x1234)));
        assert!(!t.task_return_completed(), "take must clear the completed flag");
        assert!(t.take_return_value().is_none(), "second take yields None");
    }

    #[test]
    fn m12c_double_task_return_traps_before_take() {
        let mut t = AsyncTaskTable::default();
        t.set_return_value(ComponentValue::Bool(true)).unwrap();
        let err = t
            .set_return_value(ComponentValue::Bool(false))
            .expect_err("second capture before take must fail");
        assert!(matches!(err, AsyncTaskError::TaskReturnAlreadySet));
        // The captured value survives the failed second capture.
        let out = t.take_return_value().unwrap();
        assert!(matches!(out, ComponentValue::Bool(true)));
    }

    #[test]
    fn m12c_take_then_capture_succeeds_for_next_task() {
        let mut t = AsyncTaskTable::default();
        t.set_return_value(ComponentValue::S64(-1)).unwrap();
        assert!(matches!(t.take_return_value().unwrap(), ComponentValue::S64(-1)));
        t.set_return_value(ComponentValue::S64(-2)).expect("post-take capture ok");
        assert!(matches!(t.take_return_value().unwrap(), ComponentValue::S64(-2)));
    }

    // -----------------------------------------------------------------
    // Tier-B — task-id-keyed context store.
    //
    // These pin the behaviour the counter's mount body needs under JSPI:
    // context slots survive the whole task lifecycle, and are isolated
    // between successive tasks. wit-bindgen-rt 0.44's async_support
    // pattern is `context.set(0, FutureState*)` in the lift body, then
    // `context.get(0)` in a callback iteration; between those two
    // operations the browser JS host may unwind the wasm-cm dispatch
    // stack (JSPI-suspend) and later re-enter for the callback tick.
    // As long as `begin_task`/`end_task` bracket the whole cycle, the
    // pointer round-trips through the same task entry.
    // -----------------------------------------------------------------

    #[test]
    fn tier_b_begin_task_allocates_monotonic_ids_starting_at_one() {
        let mut t = AsyncTaskTable::default();
        assert!(t.current_task().is_none(), "no task at rest");
        let id1 = t.begin_task();
        assert_eq!(id1, 1, "id 0 is reserved for the implicit fallback");
        assert_eq!(t.current_task(), Some(1));
        t.end_task();
        assert!(t.current_task().is_none());
        let id2 = t.begin_task();
        assert_eq!(id2, 2, "next task id is monotonic across end_task");
        t.end_task();
    }

    #[test]
    fn tier_b_context_slots_are_isolated_across_task_lifecycles() {
        let mut t = AsyncTaskTable::default();
        // Task 1 writes slot 0.
        let id1 = t.begin_task();
        assert_eq!(id1, 1);
        t.set_context(0, 0xDEAD_BEEF_u64);
        assert_eq!(t.get_context(0), 0xDEAD_BEEF_u64);
        t.end_task();
        // Task 2 reads slot 0 back as zero — the pointer stashed
        // during task 1 must NOT leak into task 2, otherwise
        // wit-bindgen-rt's `assert!(context_get().is_null())` on the
        // setup path (async_support.rs:372) trips.
        let id2 = t.begin_task();
        assert_eq!(id2, 2);
        assert_eq!(
            t.get_context(0),
            0,
            "task 2's slot 0 must not observe task 1's pointer"
        );
        t.end_task();
    }

    #[test]
    fn tier_b_context_survives_within_a_single_task_lifetime() {
        // The load-bearing invariant for wit-bindgen-rt's async_support:
        // the pointer written by the lift body must round-trip to the
        // callback iteration under the same task. Simulates the setup
        // -> yield -> callback shape without spinning up a real
        // wasmtime instance.
        let mut t = AsyncTaskTable::default();
        t.begin_task();
        t.set_context(0, 0xC0FFEE_u64); // lift body stashes FutureState*
        // ...between here and the callback read, the JS host may
        // unwind the wasm-cm dispatch stack under JSPI; the guard
        // is that we don't touch context on this table until the
        // callback fires.
        assert_eq!(
            t.get_context(0),
            0xC0FFEE_u64,
            "callback iteration must read back the pointer the lift set"
        );
        t.end_task();
    }

    #[test]
    fn tier_b_implicit_fallback_survives_when_no_begin_task_active() {
        // Backwards compat: direct-host tests that touched context
        // without a task lifecycle land on the implicit task-0 entry
        // and round-trip identically.
        let mut t = AsyncTaskTable::default();
        assert!(t.current_task().is_none());
        t.set_context(5, 0x1234);
        assert_eq!(t.get_context(5), 0x1234);
    }

    #[test]
    fn tier_b_nested_begin_task_returns_existing_id_and_preserves_context() {
        // §15.9 regression: JSPI suspend/resume can nest a fresh
        // call_export_async_core entry inside a suspended callback
        // frame. Before the depth counter, that nested begin_task
        // allocated a new id and stranded the outer's context.set
        // pointer on the prior task — which manifested as
        // wit-bindgen's `assert!(!state.is_null())` firing on the
        // very next context.get.
        let mut t = AsyncTaskTable::default();
        let outer = t.begin_task();
        assert_eq!(outer, 1, "outer gets a fresh id");
        // Outer stashes a context pointer.
        t.set_context(0, 0xC0FFEE_u64);
        // Nested begin_task must return the SAME id and NOT allocate
        // fresh (otherwise current_task flips to a new id with empty
        // context and the outer's pointer is stranded).
        let nested = t.begin_task();
        assert_eq!(nested, outer, "nested begin_task returns existing id");
        // Context is still visible from the nested scope.
        assert_eq!(
            t.get_context(0),
            0xC0FFEE_u64,
            "context survives the nested scope"
        );
        // Nested end_task decrements depth but doesn't retire.
        t.end_task();
        assert_eq!(
            t.current_task(),
            Some(outer),
            "current_task still set after inner end_task"
        );
        assert_eq!(
            t.get_context(0),
            0xC0FFEE_u64,
            "outer context survives inner end_task"
        );
        // Outer end_task actually retires.
        t.end_task();
        assert!(t.current_task().is_none(), "outer end_task clears");
        assert_eq!(
            t.get_context(0),
            0,
            "context drops after outer retirement"
        );
    }

    #[test]
    fn tier_b_multiple_nested_scopes_track_depth_correctly() {
        // Three levels of nesting cycle 0 → 1 → 2 → 3 → 2 → 1 → 0.
        let mut t = AsyncTaskTable::default();
        let id1 = t.begin_task();
        let id2 = t.begin_task();
        let id3 = t.begin_task();
        assert_eq!(id1, id2);
        assert_eq!(id2, id3, "all three see the same task id");
        t.set_context(5, 0xABCD);
        // Unwind two levels — task still live.
        t.end_task();
        t.end_task();
        assert_eq!(t.current_task(), Some(id1));
        assert_eq!(t.get_context(5), 0xABCD);
        // Final end retires.
        t.end_task();
        assert!(t.current_task().is_none());
    }

    #[test]
    fn tier_b_over_end_task_is_a_safe_noop() {
        // Calling end_task without a matching begin_task must not
        // panic or corrupt state — the AsyncTaskGuard's Drop fires
        // once per guard, but a mis-scoped guard could otherwise
        // wrap-around depth into a huge count.
        let mut t = AsyncTaskTable::default();
        t.end_task();
        t.end_task();
        assert!(t.current_task().is_none());
        // Fresh begin/end still works after the over-ends.
        let id = t.begin_task();
        assert_eq!(id, 1);
        t.end_task();
        assert!(t.current_task().is_none());
    }

    #[test]
    fn tier_b_end_task_frees_the_entry_so_tasks_does_not_leak() {
        // Cycle many begin/end pairs; `tasks` should stay bounded
        // (implicit-0 + at most one in-flight).
        let mut t = AsyncTaskTable::default();
        for _ in 0..64 {
            t.begin_task();
            t.set_context(0, 42);
            t.end_task();
        }
        assert_eq!(
            t.tasks.len(),
            1,
            "only the implicit-task entry should remain after cycling"
        );
    }

    // -----------------------------------------------------------------
    // M12e-alpha — wake queue on RuntimeInstance.
    //
    // These pin the drain/enqueue contract call_export_async_core's
    // WAIT/POLL branch depends on: fire_wake_on_sets → wake_queue,
    // drain_wake_for_set → pop-front, isolation between distinct set
    // handles, empty-set cleanup so the map doesn't grow without
    // bound. The full loop-integration test lives at the async-lift
    // fixture level (crates/m12c-async-lift-fixture/) rather than
    // here — this block only verifies the storage.
    // -----------------------------------------------------------------

    fn make_wake_queue() -> Arc<nospin::Mutex<BTreeMap<u32, VecDeque<(u32, u32, u32)>>>> {
        Arc::new(nospin::Mutex::new(BTreeMap::new()))
    }

    fn enqueue(
        q: &Arc<nospin::Mutex<BTreeMap<u32, VecDeque<(u32, u32, u32)>>>>,
        set: u32,
        entry: (u32, u32, u32),
    ) {
        q.lock().entry(set).or_default().push_back(entry);
    }

    fn drain(
        q: &Arc<nospin::Mutex<BTreeMap<u32, VecDeque<(u32, u32, u32)>>>>,
        set: u32,
    ) -> Option<(u32, u32, u32)> {
        let mut g = q.lock();
        let entry = g.get_mut(&set)?;
        let out = entry.pop_front();
        if entry.is_empty() {
            g.remove(&set);
        }
        out
    }

    #[test]
    fn m12e_alpha_wake_queue_drain_returns_none_for_stale_set() {
        let q = make_wake_queue();
        assert!(drain(&q, 0).is_none());
        assert!(drain(&q, u32::MAX).is_none());
    }

    #[test]
    fn m12e_alpha_wake_queue_enqueue_then_drain_round_trips() {
        let q = make_wake_queue();
        enqueue(&q, 7, (waitable_event::STREAM_READ as u32, 0xDEAD, 0));
        let out = drain(&q, 7).expect("first drain returns the entry");
        assert_eq!(out, (waitable_event::STREAM_READ as u32, 0xDEAD, 0));
        assert!(drain(&q, 7).is_none(), "queue empties after one drain");
    }

    #[test]
    fn m12e_alpha_wake_queue_preserves_fifo_within_a_set() {
        let q = make_wake_queue();
        enqueue(&q, 1, (10, 100, 0));
        enqueue(&q, 1, (11, 101, 0));
        enqueue(&q, 1, (12, 102, 0));
        assert_eq!(drain(&q, 1), Some((10, 100, 0)));
        assert_eq!(drain(&q, 1), Some((11, 101, 0)));
        assert_eq!(drain(&q, 1), Some((12, 102, 0)));
        assert!(drain(&q, 1).is_none());
    }

    #[test]
    fn m12e_alpha_wake_queue_isolates_distinct_set_handles() {
        let q = make_wake_queue();
        enqueue(&q, 1, (waitable_event::STREAM_READ as u32, 1000, 0));
        enqueue(&q, 2, (waitable_event::FUTURE_READ as u32, 2000, 0));
        // Draining set 1 must not consume set 2's entry.
        assert_eq!(
            drain(&q, 1),
            Some((waitable_event::STREAM_READ as u32, 1000, 0))
        );
        assert_eq!(
            drain(&q, 2),
            Some((waitable_event::FUTURE_READ as u32, 2000, 0))
        );
    }

    #[test]
    fn m12e_alpha_wake_queue_drops_set_key_when_last_entry_removed() {
        // Prevents the map from growing without bound if a session
        // fires many wakes for many distinct sets over its lifetime.
        let q = make_wake_queue();
        for set in 0..64_u32 {
            enqueue(&q, set, (0, set, 0));
        }
        assert_eq!(q.lock().len(), 64);
        for set in 0..64_u32 {
            let _ = drain(&q, set);
        }
        assert!(q.lock().is_empty(), "all set keys freed after drain");
    }

    #[test]
    fn tier_b_reset_for_new_task_ends_in_flight_and_clears_implicit() {
        // Legacy tier-A entrypoint must still work — tier-A callers
        // used it to guarantee an empty slot before a fresh lift.
        let mut t = AsyncTaskTable::default();
        // Touch implicit slots.
        t.set_context(0, 111);
        // Also start (and forget to end) an explicit task.
        t.begin_task();
        t.set_context(0, 222);
        // Reset should end the in-flight task AND clear implicit.
        t.reset_for_new_task();
        assert!(t.current_task().is_none());
        assert_eq!(t.get_context(0), 0);
        assert!(!t.task_return_completed());
        assert!(t.take_return_value().is_none());
    }

    // -----------------------------------------------------------------
    // Wall 11 (provider-side ordering translation) — see
    // [`extract_iface_func_names`] and the canon-lower Instance-typed
    // arm in [`Runtime::synthesize_canon_lower_func`].
    //
    // A wac composition satisfies a nested-component's subset-typed
    // import from the outer component's FULL-typed HostCallback
    // provider. The nested's canon-lower on any subset export must
    // dispatch through the FULL provider's function-name ordering (the
    // JS-side host-provider registered against the FULL interface) —
    // not the subset's local Func-export index. These tests pin the
    // helper that extracts the FULL ordering.
    // -----------------------------------------------------------------

    #[test]
    fn wall11_extract_iface_func_names_orders_by_wire_export_order() {
        // Build a component with a single instance-typed import whose
        // body declares three funcs in wire order:
        //   a-func, b-func, c-func
        // extract_iface_func_names must return them in that exact
        // order — that is the ordering the FULL provider (JS host)
        // registered against, so a subset's projected_name lookup
        // must find them by index.
        use alloc::sync::Arc;
        use wasmcm_ir::instances::{Origin, ResolvedRef};
        use wasmcm_ir::{
            ComponentTypeExtern, Import, InstanceTypeBody, InstanceTypeDecl,
        };
        let mut c = Component::empty(0);
        // Placeholder func type (params/result irrelevant here).
        let func_ty = FuncType {
            params: alloc::boxed::Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
            result: Some(ValType::Prim(PrimValType::U32)),
            is_async: false,
        };
        c.types.push(TypeDef::Func(func_ty.clone()));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));
        let a_name = c.strings.intern("a-func");
        let b_name = c.strings.intern("b-func");
        let c_name = c.strings.intern("c-func");
        let iface_body = InstanceTypeBody {
            decls: alloc::boxed::Box::from([
                InstanceTypeDecl::Export {
                    name: a_name,
                    ty: ComponentTypeExtern::Func(TypeIdx(0)),
                },
                InstanceTypeDecl::Export {
                    name: b_name,
                    ty: ComponentTypeExtern::Func(TypeIdx(0)),
                },
                InstanceTypeDecl::Export {
                    name: c_name,
                    ty: ComponentTypeExtern::Func(TypeIdx(0)),
                },
            ]),
        };
        c.types.push(TypeDef::Instance(iface_body));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(1)));
        // Register the import so component.imports is populated —
        // extract_iface_func_names only reads the type body, not
        // component.imports directly, but the outer instantiate path
        // walks imports to find the ty ordinal, so we mirror the wire.
        c.imports.push(Import {
            name: wasmcm_ir::ExternName {
                name: "iface:test/multi@0.1.0".into(),
                attrs: alloc::boxed::Box::from([] as [wasmcm_ir::ExternAttribute; 0]),
            },
            ty: ExternType::Instance(TypeIdx(1)),
        });
        // Also register instance-space so the wire is internally
        // consistent (this happens naturally in production but we
        // reproduce it here so future test-side invariants stay stable).
        c.instances_by_idx
            .push(ResolvedRef::new(Origin::Import(0)));
        // Silence Arc unused warning — extract_iface_func_names takes
        // a &Component reference; the Arc wrap mirrors production.
        let _ = Arc::new(&c);
        let names = extract_iface_func_names(&c, TypeIdx(1));
        assert_eq!(
            names,
            alloc::vec!["a-func".to_string(), "b-func".to_string(), "c-func".to_string()],
            "Wall 11: extract_iface_func_names must return func-export names in wire order"
        );
    }

    #[test]
    fn wall11_extract_iface_func_names_skips_non_func_exports_and_types() {
        // Type/alias decls and non-func exports (resources, types)
        // must not contribute to the returned ordering — the JS
        // provider only registers func slots, so only func-typed
        // exports count.
        use wasmcm_ir::instances::{Origin, ResolvedRef};
        use wasmcm_ir::{
            ComponentTypeExtern, InstanceTypeBody, InstanceTypeDecl, TypeBound,
        };
        let mut c = Component::empty(0);
        let func_ty = FuncType {
            params: alloc::boxed::Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
            result: Some(ValType::Prim(PrimValType::U32)),
            is_async: false,
        };
        c.types.push(TypeDef::Func(func_ty));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));
        let variant_body = TypeDef::Defined(wasmcm_ir::DefValType::Variant(
            alloc::boxed::Box::from([wasmcm_ir::VariantCase {
                name: c.strings.intern("only-case"),
                ty: None,
                refines: None,
            }]),
        ));
        c.types.push(variant_body.clone());
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(1)));
        let err_name = c.strings.intern("some-error");
        let f_name = c.strings.intern("only-func");
        let iface_body = InstanceTypeBody {
            decls: alloc::boxed::Box::from([
                // Type decl — grows local type space, does NOT count
                // as a provider slot.
                InstanceTypeDecl::Type(alloc::boxed::Box::new(variant_body)),
                // Type-typed export — does NOT count as a provider
                // slot (this is `some-error = variant {…}` shape).
                InstanceTypeDecl::Export {
                    name: err_name,
                    ty: ComponentTypeExtern::Type(TypeBound::Eq(TypeIdx(0))),
                },
                // Func-typed export — the ONE provider slot.
                InstanceTypeDecl::Export {
                    name: f_name,
                    ty: ComponentTypeExtern::Func(TypeIdx(0)),
                },
            ]),
        };
        c.types.push(TypeDef::Instance(iface_body));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(2)));
        let names = extract_iface_func_names(&c, TypeIdx(2));
        assert_eq!(
            names,
            alloc::vec!["only-func".to_string()],
            "Wall 11: type decls and non-func exports must not contribute to the \
             provider's func-slot ordering — only Export{{ty: Func(_)}} entries count"
        );
    }

    // -----------------------------------------------------------------
    // Wall 20 (own<T> lower through the HostCallback trampoline)
    // -----------------------------------------------------------------
    //
    // Wall 20 surfaces at the wac-composed adopt-mode pipeline when the
    // ORT provider (satisfied via `ImportedInstance::HostCallback`)
    // returns an `own<session>` handle for
    // `host:onnx-runtime/runtime.session.load`. The result-side
    // `store_value_at_dyn` walker reaches `DefValType::Own(TypeIdx(0))`
    // in the interface's LOCAL type space (the interface declares an
    // abstract `type (sub resource) session` at local slot 0) and asks
    // `resolve_resource_id_local` for the outer `ResourceId`. Wall 20's
    // failure shape was that the trampoline's `ResourceCtx.local_to_outer_res`
    // was hardwired to `None`, so the wall-12 outer-preimage fallback
    // never fired and the walker fell through to `resources.resource_id(
    // TypeIdx(0))` against the OUTER type space — where TypeIdx(0) is
    // not a resource, surfacing as `UnknownResourceType { type_idx:
    // TypeIdx(0) }`.
    //
    // The fix threads `local_to_outer` from
    // [`resolve_interface_func_slot`] through
    // [`Runtime::mint_host_callback_handle_with_local`] →
    // [`Runtime::mint_host_callback_handle_memfull`] (and its async
    // sibling) into the trampoline's ResourceCtx capture. This test
    // pins the upstream half of the plumbing: given a wall-20-shaped
    // interface (abstract sub-resource + func returning `own<T>` for it)
    // and a matching outer `Alias::InstanceExport { sort: Type, name:
    // "session" }` slot at outer TypeIdx `k`, `resolve_interface_func_slot`
    // returns a `local_to_outer` vec whose slot for the func's ref
    // TypeIdx carries `Some(TypeIdx(k))` — exactly the preimage the
    // trampoline's `resolve_resource_id_local` needs to succeed. The
    // downstream half (that `resolve_resource_id_local` consumes the
    // preimage to reach the outer `ResourceId`) is pinned by
    // [`marshal::wall_12_layout_tests::wall_12_resolve_resource_id_local_uses_outer_preimage_for_abstract_slot`].
    #[test]
    fn wall_20_resolve_interface_func_slot_lifts_alias_instanceexport_onto_abstract_resource() {
        use wasmcm_ir::instances::{Origin, ResolvedRef};
        use wasmcm_ir::{
            Alias, ComponentTypeExtern, DefValType, Import, InstanceTypeBody,
            InstanceTypeDecl, TypeBound, TypeDef,
        };
        // Layout mirrors the wire wit-bindgen emits for wac-composed
        // host-side resource-returning imports (e.g.
        // host:onnx-runtime/runtime.session.load):
        //
        //   Interface body (Instance type):
        //     local 0: (export "session" (type (sub resource)))
        //       -> local_types[0] = None (abstract)
        //     local 1: type load-ty = func(x: u32) -> own<local[0]>
        //       -> TypeDef::Func(...)
        //     Export "load" (func local[1])
        //
        //   Outer types_by_idx:
        //     [0] Origin::Definition — the Instance body
        //     [1] Origin::Alias(k) — Alias::InstanceExport
        //           { sort: Type, instance: 0, name: "session" }
        //       -> this is the OUTER preimage of the interface's
        //          abstract sub-resource export.
        let mut c = Component::empty(0);
        let session_name = c.strings.intern("session");
        let load_name = c.strings.intern("load");
        let x_name = c.strings.intern("x");
        // Slot 0 of the outer's `types` (and types_by_idx) — the
        // interface body. Refs inside its InstanceTypeBody live in
        // the interface's LOCAL space, not the outer's.
        let load_func_ty = FuncType {
            params: alloc::boxed::Box::from([(x_name, ValType::Prim(PrimValType::U32))]),
            // `own<local[0]>` — local slot 0 (the abstract sub-resource
            // export). The `Ref(TypeIdx(0))` here is INSIDE the
            // Own body, which itself is a Defined type living at
            // local slot 1.
            result: Some(ValType::Ref(TypeIdx(1))),
            is_async: false,
        };
        let iface_body = InstanceTypeBody {
            decls: alloc::boxed::Box::from([
                InstanceTypeDecl::Export {
                    name: session_name,
                    ty: ComponentTypeExtern::Type(TypeBound::SubResource),
                },
                InstanceTypeDecl::Type(alloc::boxed::Box::new(TypeDef::Defined(
                    DefValType::Own(TypeIdx(0)),
                ))),
                InstanceTypeDecl::Type(alloc::boxed::Box::new(TypeDef::Func(load_func_ty))),
                InstanceTypeDecl::Export {
                    name: load_name,
                    ty: ComponentTypeExtern::Func(TypeIdx(2)),
                },
            ]),
        };
        c.types.push(TypeDef::Instance(iface_body));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));
        c.imports.push(Import {
            name: wasmcm_ir::ExternName {
                name: "host:onnx-runtime/runtime".into(),
                attrs: alloc::boxed::Box::from([] as [wasmcm_ir::ExternAttribute; 0]),
            },
            ty: ExternType::Instance(TypeIdx(0)),
        });
        c.instances_by_idx
            .push(ResolvedRef::new(Origin::Import(0)));
        // Outer type-idx 1 — Alias::InstanceExport projecting the
        // interface's abstract `session` type export. This is the
        // outer preimage `build_resource_id_index` would key under
        // a synthetic `ResourceId` at type_idx_to_id[1]. The wall-20
        // fix threads this back to the trampoline so a returned
        // handle's on-wire lowering resolves cleanly rather than
        // falling through to the outer's TypeIdx(0) (which points at
        // the Instance body — NOT a resource — surfacing wall 20).
        c.aliases.push(Alias::InstanceExport {
            sort: wasmcm_ir::SortTag::Type,
            instance: 0,
            name: session_name,
        });
        c.types_by_idx.push(ResolvedRef::new(Origin::Alias(0)));
        let (func_slot, _func_ty, local_types, local_to_outer) =
            resolve_interface_func_slot(&c, TypeIdx(0), "load")
                .expect("wall-20 fixture: `load` func-slot must resolve");
        assert_eq!(
            func_slot, 0,
            "the interface has exactly one func-typed export; its \
             subset-local slot must be 0"
        );
        // The abstract sub-resource export lands at local slot 0 with
        // a None body — the local-slot-only path of
        // `resolve_resource_id_local` short-circuits with no direct
        // hit here, forcing the outer-preimage fallback.
        assert!(
            local_types.first().and_then(Clone::clone).is_none(),
            "local slot 0 (the sub-resource export) must have a None body"
        );
        // Wall 20 invariant: the named-export scan in
        // `resolve_interface_func_slot` layered the outer TypeIdx(1)
        // preimage onto local slot 0 by matching the
        // `Alias::InstanceExport { name: "session" }` slot against
        // the interface's type export named `session`. Without this
        // layering the trampoline's ResourceCtx would have no route
        // from local TypeIdx(0) to a valid outer resource id.
        assert_eq!(
            local_to_outer.first().copied().flatten(),
            Some(TypeIdx(1)),
            "wall-20 fix: `resolve_interface_func_slot` must lift the \
             outer `Alias::InstanceExport {{ sort: Type, name: \"session\" }}` \
             slot's TypeIdx onto the interface's abstract sub-resource local \
             slot — the trampoline consumes this via ResourceCtx.local_to_outer_res"
        );
    }

    // -----------------------------------------------------------------
    // M15.7g (eager sentinel for unaliased SubResource exports)
    // -----------------------------------------------------------------
    //
    // Companion to `wall_20_resolve_interface_func_slot_lifts_alias_instanceexport_onto_abstract_resource`.
    // The wall-20 test pins the shape where the outer DOES alias the
    // interface's SubResource; M15.7g pins the shape where the outer
    // does NOT (the wac-plug shim's browser:webgpu/gpu@0.8.0 shape
    // where the shim declares more resources than its Rust body
    // touches). After M15.7g, `resolve_interface_func_slot` layers a
    // sentinel preimage `SUBRES_SYNTH_BASE + slot` onto every
    // SubResource export that the outer-alias scan left as `None` —
    // so the trampoline's `resolve_resource_id_local` decodes the
    // sentinel to a synthetic imported-scope `ResourceId::new(
    // u32::MAX, slot)` rather than falling through to the
    // last-resort M15.7f fallback branch.
    #[test]
    fn m15_7g_resolve_interface_func_slot_layers_sentinel_preimage_on_unaliased_subresource() {
        use wasmcm_ir::instances::{Origin, ResolvedRef};
        use wasmcm_ir::{
            ComponentTypeExtern, DefValType, Import, InstanceTypeBody,
            InstanceTypeDecl, TypeBound, TypeDef,
        };
        // Layout mirrors the wall-20 fixture but OMITS the outer
        // `Alias::InstanceExport { sort: Type, name: "session" }` slot
        // — the interface still exports `session` as an abstract
        // SubResource, but the outer never aliased it.
        let mut c = Component::empty(0);
        let session_name = c.strings.intern("session");
        let load_name = c.strings.intern("load");
        let x_name = c.strings.intern("x");
        let load_func_ty = FuncType {
            params: alloc::boxed::Box::from([(x_name, ValType::Prim(PrimValType::U32))]),
            result: Some(ValType::Ref(TypeIdx(1))),
            is_async: false,
        };
        let iface_body = InstanceTypeBody {
            decls: alloc::boxed::Box::from([
                InstanceTypeDecl::Export {
                    name: session_name,
                    ty: ComponentTypeExtern::Type(TypeBound::SubResource),
                },
                InstanceTypeDecl::Type(alloc::boxed::Box::new(TypeDef::Defined(
                    DefValType::Own(TypeIdx(0)),
                ))),
                InstanceTypeDecl::Type(alloc::boxed::Box::new(TypeDef::Func(load_func_ty))),
                InstanceTypeDecl::Export {
                    name: load_name,
                    ty: ComponentTypeExtern::Func(TypeIdx(2)),
                },
            ]),
        };
        c.types.push(TypeDef::Instance(iface_body));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));
        c.imports.push(Import {
            name: wasmcm_ir::ExternName {
                name: "browser:webgpu/gpu@0.8.0".into(),
                attrs: alloc::boxed::Box::from([] as [wasmcm_ir::ExternAttribute; 0]),
            },
            ty: ExternType::Instance(TypeIdx(0)),
        });
        c.instances_by_idx
            .push(ResolvedRef::new(Origin::Import(0)));
        // NB: no outer `Alias::InstanceExport { name: "session" }` slot
        // — the outer never touches the resource from Rust.
        let (func_slot, _func_ty, local_types, local_to_outer) =
            resolve_interface_func_slot(&c, TypeIdx(0), "load")
                .expect("M15.7g fixture: `load` func-slot must resolve");
        assert_eq!(func_slot, 0);
        assert!(
            local_types.first().and_then(Clone::clone).is_none(),
            "local slot 0 (the sub-resource export) must have a None body"
        );
        let outer0 = local_to_outer.first().copied().flatten();
        assert!(
            outer0.is_some(),
            "M15.7g: the sentinel scan must layer a preimage on the \
             unaliased SubResource local slot 0 — the trampoline's \
             ResourceCtx would otherwise have no route to a pass-through id"
        );
        let outer0 = outer0.expect("checked above");
        assert!(
            outer0.0 >= SUBRES_SYNTH_BASE,
            "M15.7g: the layered preimage for an unaliased SubResource \
             must land in the sentinel range [SUBRES_SYNTH_BASE, u32::MAX] \
             (got {outer0:?}) so `resolve_resource_id_local` decodes it \
             to a synthetic imported-scope id rather than probing \
             `type_idx_to_id` for a non-existent outer slot",
        );
        assert_eq!(
            outer0.0 - SUBRES_SYNTH_BASE,
            0,
            "M15.7g: sentinel encoding derives the resource-slot from \
             the local TypeIdx — slot 0 must decode back to slot 0 so \
             the id `ResourceId::new(u32::MAX, 0)` is stable across \
             re-entry into the same trampoline"
        );
    }
}
