//! Import-source types + canon-lift bridging.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes from the pre-split shape.
//!
//! Contains the family a caller uses to satisfy a component's
//! declared component-level imports (M7 + Wall 2 of the full-
//! sandwich walls), plus the canon-opts cache the trampolines
//! consume:
//!
//!   - `ImportedInstance` — public enum the caller passes to
//!     `Runtime::instantiate_with_imports`
//!   - `HostCallbackMemory` — memory-mode context (holdout-3.5)
//!   - `HostProviderId` — provider handle newtype
//!   - `HostCallbackDispatch` — type alias for the dispatch closure
//!   - `OuterCtx` — outer-scope resolution context
//!   - `RefImportSource` — the crate-private ImportedInstance
//!     analogue (single-lifetime `&RuntimeInstance` variant)
//!   - `ImportSatisfaction` + `ImportSource` — bind-time
//!     validation records
//!   - `ResolvedCanonOpts` — cached canon-lift opts
//!   - `export_ascribed_func_type` + `shim_ascribed_func_type` —
//!     canon-lift FuncType resolution against an ascribed export
//!
//! Every extracted top-level item is `pub(crate)` (or higher when
//! it was `pub` pre-split). `RuntimeInstance` references inside
//! `ImportedInstance::Instance{instance: ...}` and
//! `RefImportSource::Instance(&...)` resolve through the crate
//! root — `RuntimeInstance` remains `pub` in lib.rs.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_canonical::{ComponentValue, StringEncoding};
use wasmcm_host_api::{FuncHandle, HostFuncCallbackExt, MemoryHandle};
use wasmcm_ir::{Component, ExternType, FuncType, SortIdx, TypeDef, TypeIdx, ValType};

use crate::{marshal, resolve_type_def, RuntimeError, RuntimeInstance};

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
pub(crate) struct OuterCtx {
    pub(crate) memory: wasmcm_host_api::MemoryHandle,
    pub(crate) realloc: wasmcm_host_api::FuncHandle,
    pub(crate) string_encoding: StringEncoding,
    #[allow(dead_code)]
    pub(crate) has_realloc: bool,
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
pub(crate) enum RefImportSource<'a> {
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
pub(crate) struct ResolvedCanonOpts {
    pub(crate) memory: Option<MemoryHandle>,
    pub(crate) realloc: Option<FuncHandle>,
    pub(crate) post_return: Option<FuncHandle>,
    pub(crate) string_encoding: StringEncoding,
    /// M12e-beta.2: resolved `opts.callback` handle. `Some` when the
    /// canon lift/lower declared `opts.callback = Some(F)`; the host
    /// invokes it via [`RuntimeInstance::invoke_lift_callback`] on
    /// task completion. Bind-time resolution ensures a bad callback
    /// index surfaces here rather than at first invocation.
    pub(crate) callback: Option<FuncHandle>,
    /// M12c call-export follow-up: `true` when the lift declared
    /// `opts.async_ = true` OR `opts.always_task_return = true` — the
    /// two shapes that produce a single packed-i32 return convention
    /// per Canon.md §Async lift instead of the standard scalar /
    /// aggregate / memory-mode flat return. `call_export_core`
    /// branches on this bit into [`RuntimeInstance::call_export_async_core`]
    /// which drives the callback state machine until `task.return`
    /// captures the payload in `AsyncTaskTable`. See
    /// `docs/m12c-call-export-async-lift.md`.
    pub(crate) async_lift: bool,
}

/// Return the `TypeIdx` if `export.ascribed` is a `Func(TypeIdx)`.
/// A missing or non-func ascription returns `None`.
pub(crate) fn export_ascribed_func_type(export: &wasmcm_ir::Export) -> Option<TypeIdx> {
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
pub(crate) fn shim_ascribed_func_type<'a>(
    component: &'a Component,
    export: &wasmcm_ir::Export,
) -> Option<&'a FuncType> {
    let idx = export_ascribed_func_type(export)?;
    match resolve_type_def(component, idx)? {
        TypeDef::Func(f) => Some(f),
        _ => None,
    }
}
