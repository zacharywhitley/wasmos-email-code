//! Runtime binding + adapter-cache + signature-cache types.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes from the pre-split shape.
//!
//! Contains the runtime's internal type catalogue that lives between
//! the `Runtime` / `RuntimeInstance` structs and the marshal /
//! adapter-gen layers:
//!
//!   - `CallExportCoreOutcome` — the call-export inner-loop return
//!     tuple (`(Vec<ComponentValue>, Option<(FuncHandle, Vec<Value>)>)`)
//!   - `params_tuple_layout` + `marshal_size` + `marshal_align` —
//!     memory-mode spill layout helpers (thin `marshal::` wrappers)
//!   - Binding family: `ExportBinding` + `ExportBindingKind` +
//!     `InstanceExportBinding` + `ImportedFuncBinding` +
//!     `LocalBinding` (M4/M7 canon-lift bind-time bookkeeping)
//!   - `pub enum AdapterPolicy` — the generated-adapter policy knob
//!     surfaced on `Runtime`
//!   - `GeneratedAdapter` + `AdapterDirection` + `AdapterCacheKey` +
//!     `AdapterCacheEntry` (M10 R1 adapter cache)
//!   - `FuncTypeFingerprint` + `DefValFingerprint` (adapter cache
//!     key components — previously siblings of AdapterCacheEntry;
//!     see the ir_helpers.rs extraction commit's note)
//!   - `DelegateBinding` (M7 composition — Delegate flavour of
//!     ExportBindingKind)
//!   - `SignatureCache` + `impl` (bind-time canon-lower signature
//!     memoisation)
//!   - `ParamSlot` + `ResultSlot` + `impl ParamSlot` (canon-lift
//!     bind-time arg-slot classification)
//!   - `string_encoding_tag` + `is_scalar_prim` (helper const fns)
//!
//! Every extracted top-level item is `pub(crate)` (or higher when
//! it was `pub` pre-split — `AdapterPolicy` stays `pub` and is
//! re-exported at crate root).

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_canonical::{ComponentValue, StringEncoding};
use wasmcm_host_api::{FuncHandle, InstanceHandle, ModuleHandle, Value};
use wasmcm_ir::{Component, FuncType, PrimValType, TypeIdx, ValType};

use crate::{marshal, plan, ResolvedCanonOpts, RuntimeError};

/// element is the lifted result vector; second is the pending
/// `(post-return-func, flat-values)` pair the caller still owes, or
/// `None` if the lift declared no `(post-return)` opt.
pub(crate) type CallExportCoreOutcome = (Vec<ComponentValue>, Option<(FuncHandle, Vec<Value>)>);

/// Compute a func's params-tuple size + alignment for the memory-mode
/// spill layout.
pub(crate) fn params_tuple_layout(component: &Component, ty: &FuncType) -> Result<(u32, u32), RuntimeError> {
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

pub(crate) fn marshal_size(component: &Component, vt: &ValType) -> Result<u32, RuntimeError> {
    marshal::size_of_vt(component, vt)
}

pub(crate) fn marshal_align(component: &Component, vt: &ValType) -> Result<u32, RuntimeError> {
    marshal::align_of_vt(component, vt)
}

// -----------------------------------------------------------------------------
// Internal cached-export state.
// -----------------------------------------------------------------------------

/// One cached export.
#[derive(Debug)]
pub(crate) struct ExportBinding {
    /// Where the callable body lives: either directly in this
    /// instance's own canon-lift table (`Local`) or a delegate that
    /// re-exports a nested-component instance's canon-lift binding
    /// (`Delegate`, M7 composition).
    pub(crate) kind: ExportBindingKind,
}
/// The flavours of [`ExportBinding`] the runtime tracks.
#[derive(Debug, Clone)]
pub(crate) enum ExportBindingKind {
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
pub(crate) struct InstanceExportBinding {
    /// Ordinal into [`RuntimeInstance::nested_instances`] naming the
    /// nested component instance being re-exported (or, for an aliased
    /// chain, the sibling nested instance rooting the projection).
    #[allow(dead_code)]
    pub(crate) nested_idx: usize,
    /// Chain of interface-export names to project through after
    /// reaching `nested_instances[nested_idx]`. Empty for the direct
    /// (non-aliased) case.
    #[allow(dead_code)]
    pub(crate) projection: Vec<String>,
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
pub(crate) struct ImportedFuncBinding {
    /// Direct callable handle for the underlying core func. Kept as a
    /// standalone field (not read out of `local`) so the sandwich
    /// canon-lower target walker can retrieve it even when the
    /// call_export routing view isn't materialised.
    pub(crate) handle: FuncHandle,
    /// Component-level signature the shim's export declares. Same
    /// standalone rationale as `handle`.
    pub(crate) func_ty: FuncType,
    /// Full local-binding view materialised at bind time when the
    /// outer's canon-lift opts resolved. Present enables
    /// `call_export_core` routing; absent surfaces the pre-Wall-11
    /// Unsupported diagnostic.
    pub(crate) local: Option<LocalBinding>,
    /// Stage-1 diagnostic uplift: when `local` is `None`, carries the
    /// swallowed `resolve_canon_opts` error message threaded through
    /// from [`RefImportSource::Func::canon_opts_err`]. Included in the
    /// `call_export` diagnostic so callers see WHY resolution failed.
    pub(crate) local_err: Option<alloc::string::String>,
}

/// The `Local` flavour of [`ExportBindingKind`] — the M3–M6 shape.
#[derive(Debug, Clone)]
pub(crate) struct LocalBinding {
    /// Runtime handle for the core func the canon lift wraps.
    pub(crate) core_func: FuncHandle,
    /// Owned copy of the canon lift's declared func type. Cloned once
    /// at bind time so `call_export` can walk it without holding a
    /// borrow into the source component.
    pub(crate) func_ty: FuncType,
    /// Scalar-only signature cache, kept for the M3 shim path.
    pub(crate) signature: SignatureCache,
    /// Resolved canon-opt bag (M3 review finding P0 #7).
    pub(crate) canon_opts: ResolvedCanonOpts,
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
    pub(crate) adapter: GeneratedAdapter,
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
    pub(crate) marshal_plan: Option<Arc<plan::MarshalPlan>>,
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
pub(crate) enum GeneratedAdapter {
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
pub(crate) enum AdapterDirection {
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
pub(crate) struct AdapterCacheKey {
    pub(crate) fingerprint: FuncTypeFingerprint,
    pub(crate) direction: AdapterDirection,
    pub(crate) has_post_return: bool,
    pub(crate) string_encoding: u8,
}

/// Fold [`wasmcm_canonical::StringEncoding`] into a small `u8` tag
/// suitable for use inside [`AdapterCacheKey`] (which needs `Ord` for
/// the [`BTreeMap`] backing the cache).
pub(crate) const fn string_encoding_tag(e: StringEncoding) -> u8 {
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
pub(crate) struct AdapterCacheEntry {
    pub(crate) module: ModuleHandle,
}

/// Structural fingerprint of a [`FuncType`] with all `ValType::Ref`
/// references resolved through the source component. Two funcs with
/// the same wire shape produce the same fingerprint even when their
/// type-idx spaces are laid out differently.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct FuncTypeFingerprint {
    pub(crate) params: alloc::vec::Vec<DefValFingerprint>,
    pub(crate) result: Option<DefValFingerprint>,
    pub(crate) is_async: bool,
}

/// Structural fingerprint of a resolved defined value type. Skipping
/// label strings (fields, cases) — the wire form is layout-only, so
/// two records that differ only in field labels share a fingerprint
/// and thus a compiled adapter.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DefValFingerprint {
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
pub(crate) struct DelegateBinding {
    /// Ordinal into [`RuntimeInstance::nested_instances`] naming the
    /// nested component instance that actually owns the canon-lift
    /// binding.
    pub(crate) nested_idx: usize,
    /// Export name to look up on that nested instance. Together with
    /// `nested_idx` this uniquely identifies the underlying
    /// [`LocalBinding`] the delegate forwards to.
    pub(crate) export_name: String,
}

/// A digested version of the IR's [`wasmcm_ir::FuncType`] used by
/// [`RuntimeInstance::call_scalar_export`] for its early scalar-only
/// diagnostic. [`RuntimeInstance::call_export`] does not consult this
/// cache — the general path walks the full type shape via
/// [`crate::marshal`] every call.
#[derive(Debug, Clone)]
pub(crate) struct SignatureCache {
    pub(crate) params: Vec<ParamSlot>,
    pub(crate) result: ResultSlot,
}

impl SignatureCache {
    pub(crate) fn from_func_type(ty: &wasmcm_ir::FuncType) -> Self {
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
pub(crate) enum ParamSlot {
    Scalar(PrimValType),
    NonScalar { kind: &'static str },
}

#[derive(Debug, Copy, Clone)]
pub(crate) enum ResultSlot {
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

pub(crate) const fn is_scalar_prim(p: PrimValType) -> bool {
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
