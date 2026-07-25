//! Generated adapter modules for the Canonical ABI (Milestone 10 R1).
//!
//! The Canonical-ABI reference path today lives in
//! [`wasmcm_canonical`]: an in-process interpreter that walks the
//! component-level [`FuncType`] shape at every call, dispatching on
//! primitive kind, string encoding, aggregate layout, and so on. That
//! is *correct* but pays a per-call type-walk cost on every lift and
//! every lower.
//!
//! The plan §13 "generated adapter mode" replaces the interpreter on
//! hot paths with a *synthesized* core-Wasm module: one small function
//! per (canon-lift / canon-lower / fused-lift-then-lower) shape,
//! specialized to the concrete flat form and to the concrete opt bag
//! (`memory`, `realloc`, `post-return`, `string-encoding`). The
//! generated module is then compiled by the underlying engine
//! (Wasmtime, Endive, or another target) and called directly — no
//! interpreter frame between the caller and the core function.
//!
//! # M10 round-1 scope
//!
//! - Scalar params & results (twelve numeric arms + `char`) — as in
//!   the POC.
//! - Fixed-shape aggregate value types whose flat form is a plain
//!   passthrough: `record`, `tuple`, `enum`, `flags`, `own`, `borrow`.
//! - Variant / option / result — the flat form is a `[i32 disc |
//!   joined-payload…]` sequence. The generator lets the joined form
//!   flow through verbatim; per-case coercion into case-specific flat
//!   types is a fused-lift-then-lower concern documented in §13 and
//!   deferred to the R2 round.
//! - `string` and `list<T>` (and aggregates transitively carrying
//!   them) — the flat form is a `[i32 ptr, i32 code-units-or-count]`
//!   pair. In canon-lift trampoline mode, this pair simply flows
//!   through to the core target, which reads/writes its own linear
//!   memory using the pointer it receives. Materialisation of the
//!   payload from source-side memory into target-side memory is a
//!   fused lift-then-lower concern deferred to the R2 round —
//!   flat-passthrough of the header is correct and sufficient for
//!   canon lift with a native core callee (which is what the
//!   Milestone-10 hot path uses).
//! - Multi-slot returns: the POC's one-flat-slot cap is lifted so a
//!   flat aggregate result (e.g. `tuple<s32, u32>` → `[i32, i32]`)
//!   works end-to-end. The Canonical-ABI's `MAX_FLAT_RESULTS` spill
//!   rule is a *caller* concern and lives one layer up; this crate
//!   emits whatever flat form the type-shape dictates.
//!
//! What is **not** covered by round-1 — returns
//! [`GenError::MemoryModeNotYetImplemented`] up front so callers can
//! transparently fall back to the interpreter:
//!
//! - Fused lift-then-lower emission for the remaining `string` /
//!   `list<T>` shapes — see [`generate_fused_lift_adapter`] for the
//!   R4 landing surface. R4.1 landed `list<u8>` and utf-8 `string`
//!   (single `memory.copy` between two named memories + a
//!   target-side `realloc`). **R4.2** extends this to utf-16 and
//!   latin1+utf16 `string`s (derived `byte_len` via `code_units <<
//!   1`, plus a branch-free `align = 1 << (tagged >> 31)` for the
//!   latin1+utf16 tag bit) and to `list<T>` for any trivially-
//!   copyable scalar element type (`byte_len = count * elem_size`,
//!   `align = elem_align`; covers `list<u16>` / `list<u32>` /
//!   `list<u64>` / `list<f32>` / `list<f64>` / `list<char>` and
//!   their signed siblings). What remains `TODO(M10 R4.N)`:
//!   (a) fused-mode *returns* of a string / `list<T>` (needs a
//!   second, source-side realloc + mirror `memory.copy` back to
//!   `src_mem`; the current entry point takes one realloc);
//!   (b) `list<T>` where `T` carries out-of-line data
//!   (`list<string>`, `list<list<_>>`, `list<own<_>>`, or a list of
//!   aggregates containing any of those) — a per-element marshal
//!   loop is needed to copy sub-payloads / remap resource-handle
//!   indices, neither of which a bulk `memory.copy` covers.
//! - `error-context`, `stream<T>`, `future<T>`, `map<K, V>`,
//!   fixed-length lists — deferred value families.
//!
//! Every path outside the covered surface returns [`GenError`] up
//! front. When new memory-mode support arrives the generator grows
//! new code paths behind the same [`generate_lift_adapter`] /
//! [`generate_fused_lift_adapter`] entry points; the signature and
//! the byte-output contract stay the same.
//!
//! # Type resolution
//!
//! Aggregate params reach the generator through
//! [`wasmcm_ir::ValType::Ref(TypeIdx)`] references into the enclosing
//! [`wasmcm_ir::Component`]'s type table. The generator itself is
//! component-agnostic and delegates resolution to a caller-supplied
//! [`TypeResolver`]; the runtime's `SignatureCache` implements the
//! trait against the just-instantiated component. Passing
//! [`NoTypeRefs`] rejects any `Ref` up front — sufficient for
//! scalar-only shapes.
//!
//! # Signature contract
//!
//! The returned module has exactly one exported item — a function
//! named `"adapter"` whose signature is the flat form of `func_ty`
//! (see [`wasmcm_canonical::flatten`]). Callers can obtain that flat
//! form themselves from `func_ty` if they need to validate the
//! adapter's shape against their expectations.
//!
//! # `no_std`
//!
//! Compiles under `#![no_std]` with `extern crate alloc`. The tests
//! live under `tests/` and are free to use `std`.

#![no_std]

extern crate alloc;

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use wasm_encoder::{
    BlockType, CodeSection, EntityType, ExportKind, ExportSection, Function, FunctionSection,
    ImportSection, Instruction, MemArg, MemoryType, Module, TypeSection,
    ValType as WasmValType,
};
use wasmcm_canonical::{
    alignment, flatten, flatten_enum, flatten_flags, flatten_list, flatten_record,
    flatten_tuple, flatten_variant, size_of, CoreFlatType, StringEncoding,
};
use wasmcm_ir::{DefValType, FuncType, PrimValType, TypeIdx, ValType};

/// Which direction the generated adapter marshals.
///
/// The R1 flat-passthrough body is bit-identical between the two —
/// same flat signature, same target-then-optional-post-return
/// sequence. The direction still partitions the runtime's compile
/// cache because a lift and a lower for the same [`FuncType`] have
/// distinct call-site roles (host→guest vs guest→host), and the R2
/// round will grow direction-specific bodies (canon-lower has no
/// `post-return` opt, and its result path may realloc into the
/// caller's memory rather than passing through the target's memory).
///
/// Kept as a distinct type from [`wasmcm_ir::Canon`]'s `Lift` / `Lower`
/// arms so this crate does not have to depend on the IR's
/// discriminant.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub enum Direction {
    /// `canon lift`: host calls a guest export. This is the direction
    /// [`generate_lift_adapter`] emits.
    Lift,
    /// `canon lower`: guest calls a host callback. This is the
    /// direction [`generate_lower_adapter`] emits.
    Lower,
}

/// Failure modes surfaced by [`generate_lift_adapter`].
///
/// The generator deliberately returns typed errors rather than
/// panicking on every out-of-scope input — callers exercising the
/// generated-adapter path can then fall back to the interpreter
/// without a crash.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum GenError {
    /// The function type carries a value family the generator does not
    /// yet emit — e.g. `error-context`, `stream<T>`, `future<T>`,
    /// `map<K, V>`, `fixed-length-list`. Distinguished from
    /// [`Self::MemoryModeNotYetImplemented`] because these arms are
    /// deferred value families rather than "we know how, memory-mode
    /// wiring lands in R2".
    #[error("unsupported value family: {reason}")]
    UnsupportedAggregate {
        /// Short one-line reason string suitable for log output.
        reason: &'static str,
    },

    /// The function type transitively carries a value that requires
    /// the adapter itself to emit canonical-ABI `load_*` / `store_*`
    /// op sequences — the fused lift-then-lower story where a
    /// `string` / `list<T>` payload has to be copied from a source
    /// component's linear memory into a target component's memory
    /// through `realloc`. The R1 generator emits only the flat
    /// canon-lift trampoline shape (where the core target reads and
    /// writes its own memory using the ptrs it receives, and the
    /// adapter itself never touches memory); fused-mode emission lands
    /// in the R2 round. Callers seeing this error should fall back to
    /// [`wasmcm_canonical`]'s interpreter path — behaviour is
    /// identical, just slower.
    ///
    /// The R1 generator currently returns this error only for
    /// callers that opt in to fused-mode emission (a future flag on
    /// [`generate_lift_adapter`]); the default canon-lift path accepts
    /// `string` and `list<T>` as flat passthrough per the module
    /// docstring.
    #[error("value requires memory-mode marshalling (not yet emitted): {reason}")]
    MemoryModeNotYetImplemented {
        /// Short one-line reason string suitable for log output.
        reason: &'static str,
    },

    /// The function type declares a feature (async, callback opts)
    /// that the generator rejects up front.
    #[error("feature not supported by the R1 generator: {reason}")]
    UnsupportedFeature {
        /// Short one-line reason string suitable for log output.
        reason: &'static str,
    },

    /// A `ValType::Ref(TypeIdx)` was encountered but the resolver
    /// returned no entry. Usually a caller wiring bug (the resolver
    /// was constructed against a different component than the
    /// `FuncType` was extracted from).
    #[error("unresolved type reference: type index {index}")]
    UnresolvedTypeRef {
        /// The wire-level type index that failed to resolve.
        index: u32,
    },

    /// `core_target_idx` and `post_return_idx` collided. Callers must
    /// pass distinct import indices for the core target and its
    /// post-return function — the two have incompatible flat
    /// signatures (`params → results` vs `results → ()`) and cannot
    /// share an import slot.
    #[error("core_target_idx ({idx}) collides with post_return_idx")]
    TargetAndPostReturnCollide {
        /// The colliding index.
        idx: u32,
    },
}

/// Resolve a component-level [`TypeIdx`] into its underlying
/// [`DefValType`] body.
///
/// The generator uses this to walk `ValType::Ref` references while
/// computing the flat form of an aggregate parameter or result. The
/// runtime supplies an implementation that indexes into
/// `Component::types`; tests over hand-crafted func-types typically
/// pass a small array-backed table.
pub trait TypeResolver {
    /// Look up the [`DefValType`] behind `idx`, or return `None` if
    /// the index is out of range or does not name a `defvaltype`.
    fn resolve(&self, idx: TypeIdx) -> Option<&DefValType>;
}

/// A resolver that always returns `None`. Useful when the caller
/// knows every value in the func type is a scalar primitive and any
/// `Ref` would be a bug.
#[derive(Copy, Clone, Debug, Default)]
pub struct NoTypeRefs;

impl TypeResolver for NoTypeRefs {
    fn resolve(&self, _idx: TypeIdx) -> Option<&DefValType> {
        None
    }
}

/// Slice-backed resolver: `resolve(TypeIdx(i))` returns `defs.get(i)`.
///
/// Callers holding an owned `Vec<DefValType>` or a `[DefValType; N]`
/// can just pass a slice. The lifetime parameter is elided by the
/// trait impl — a `&&[DefValType]` implicitly borrows for `'a`.
impl TypeResolver for [DefValType] {
    fn resolve(&self, idx: TypeIdx) -> Option<&DefValType> {
        self.get(idx.0 as usize)
    }
}

/// Generate a core-Wasm adapter module for a `canon lift`.
///
/// The returned bytes decode as a well-formed core-Wasm module with
/// exactly one export — a function named `"adapter"` whose signature
/// is the flat form of `func_ty`. The adapter body pushes each flat
/// param on the stack, invokes the function at `core_target_idx`, and
/// (if `post_return_idx` is `Some`) invokes the post-return function
/// with the flat return values before returning them to the caller.
///
/// The generator emits placeholder imports for every func index in
/// `0..=max(core_target_idx, post_return_idx)` so the module is
/// self-contained enough to feed to a validator without any additional
/// linkage — the "target" and "post-return" imports carry their real
/// signatures, unrelated indices carry a `() -> ()` filler type.
///
/// # Arguments
///
/// - `func_ty` — the component-level function type being lifted.
/// - `resolver` — resolves any [`ValType::Ref`] the func type
///   contains. Pass [`NoTypeRefs`] for scalar-only shapes.
/// - `memory_idx` — `(memory M)` opt from the surrounding `canon
///   lift`. Accepted but unused for the flat-passthrough body (memory
///   is only touched by memory-mode marshalling, deferred to R2);
///   kept in the signature so the API is stable across the R1 → R2
///   transition.
/// - `realloc_idx` — `(realloc R)` opt. Same acceptance-but-unused
///   note as `memory_idx`.
/// - `post_return_idx` — `(post-return P)` opt. When `Some`, the
///   adapter invokes the function at that index with the flat result
///   values before returning them.
/// - `core_target_idx` — index into the resulting module's func index
///   space of the underlying core function.
/// - `string_encoding` — accepted but unused for the flat-passthrough
///   body (only `string` / `list<char>` care, and both currently error
///   with [`GenError::MemoryModeNotYetImplemented`]).
///
/// # Errors
///
/// - [`GenError::UnsupportedFeature`] if `func_ty.is_async` is set or
///   the func index space overflows.
/// - [`GenError::UnsupportedAggregate`] if any param or the result
///   transitively contains a deferred value family (`stream`,
///   `future`, `map`, `fixed-length-list`, `error-context`).
/// - [`GenError::UnresolvedTypeRef`] if a `ValType::Ref` cannot be
///   resolved through `resolver`.
///
/// `string` and `list<T>` are accepted as flat passthrough — see the
/// module docstring. [`GenError::MemoryModeNotYetImplemented`] is
/// reserved for the R2 fused lift-then-lower path.
pub fn generate_lift_adapter(
    func_ty: &FuncType,
    resolver: &dyn TypeResolver,
    memory_idx: u32,
    realloc_idx: u32,
    post_return_idx: Option<u32>,
    core_target_idx: u32,
    string_encoding: StringEncoding,
) -> Result<Vec<u8>, GenError> {
    // Accept these opts so the signature is future-proof, then
    // explicitly discard them — the flat-passthrough body has no use
    // for either the memory or the realloc slot, and the encoding
    // does not affect a flat wire (only `string` / `list<char>` care,
    // and both currently error out above).
    let _ = (memory_idx, realloc_idx, string_encoding);

    if func_ty.is_async {
        return Err(GenError::UnsupportedFeature {
            reason: "async lift",
        });
    }

    if post_return_idx == Some(core_target_idx) {
        return Err(GenError::TargetAndPostReturnCollide {
            idx: core_target_idx,
        });
    }

    let FlatShape {
        params: flat_params_wasm,
        results: flat_results_wasm,
    } = flatten_shape(func_ty, resolver)?;

    let (types, indices) = build_type_section(
        &flat_params_wasm,
        &flat_results_wasm,
        post_return_idx.is_some(),
    );
    let imports = build_import_section(&indices, core_target_idx, post_return_idx);
    let max_func_idx = core::cmp::max(core_target_idx, post_return_idx.unwrap_or(0));
    let adapter_func_idx = max_func_idx
        .checked_add(1)
        .ok_or(GenError::UnsupportedFeature {
            reason: "func index space overflow",
        })?;

    let mut functions = FunctionSection::new();
    functions.function(indices.adapter);

    let codes = build_code_section(
        &flat_params_wasm,
        &flat_results_wasm,
        core_target_idx,
        post_return_idx,
    )?;

    let mut exports = ExportSection::new();
    exports.export("adapter", ExportKind::Func, adapter_func_idx);

    let mut module = Module::new();
    module.section(&types);
    module.section(&imports);
    module.section(&functions);
    module.section(&exports);
    module.section(&codes);
    Ok(module.finish())
}

/// Generate a core-Wasm adapter module for a `canon lower`.
///
/// The canon-lower story is the mirror image of canon-lift: the
/// caller is the guest (a core function invokes an imported func the
/// guest lowered), the target is a host callback. The wire signature
/// is still the flat form of `func_ty`; the R1 body is still the
/// bit-identical flat-passthrough that [`generate_lift_adapter`]
/// emits.
///
/// The two entry points share their internals; the only observable
/// difference between them at R1 is:
/// - `canon lower` never carries a `post-return` opt (per the spec —
///   `post-return` is a lift-only concern), so `post_return_idx` is
///   not accepted here. If you have a lift with a post-return, use
///   [`generate_lift_adapter`].
/// - The runtime's compile cache keys on direction, so a lift and a
///   lower for the same `func_ty` produce distinct cache rows and
///   distinct compiled modules — the R2 round will diverge their
///   bodies (canon-lower may realloc into the caller's memory rather
///   than passing the target's memory ptr straight through).
///
/// # Arguments
///
/// Same as [`generate_lift_adapter`] apart from the absent
/// `post_return_idx`.
///
/// # Errors
///
/// Same shape as [`generate_lift_adapter`].
pub fn generate_lower_adapter(
    func_ty: &FuncType,
    resolver: &dyn TypeResolver,
    memory_idx: u32,
    realloc_idx: u32,
    core_target_idx: u32,
    string_encoding: StringEncoding,
) -> Result<Vec<u8>, GenError> {
    // Shares the whole body with `generate_lift_adapter`; the
    // R1 flat wire is symmetric.
    generate_lift_adapter(
        func_ty,
        resolver,
        memory_idx,
        realloc_idx,
        /* post_return_idx */ None,
        core_target_idx,
        string_encoding,
    )
}

/// Generate a *fused* canon-lift adapter for [M10 R4.1] — the R4
/// landing surface for `list<u8>` and utf-8 `string`.
///
/// # What "fused" means
///
/// The R1 [`generate_lift_adapter`] body is a flat passthrough: for
/// `list<u8>` / `string` the caller passes a `(ptr, len)` pair into
/// the adapter and the adapter forwards that pair to the core target
/// verbatim. The pair is meaningful only in the *target's* linear
/// memory — canon-lift with a host caller uses the runtime's
/// interpreter to `realloc` + `memory_write` the payload into the
/// target's memory *before* the adapter is invoked (see
/// `wasmcm_runtime::marshal::lower_flat_string` /
/// `lower_flat_value`'s `DefValType::List(_)` arm).
///
/// The *fused* body is different: the adapter itself moves the
/// payload from a **source** memory to a **target** memory in-guest,
/// via `memory.copy`. Every `Copy` shape uses the same
/// `realloc(0, 0, align, byte_len) -> tgt_ptr; memory.copy` skeleton;
/// only the `byte_len` / `align` derivation from the second flat
/// slot differs.
///
/// R4.1 closed two shapes with a single-instruction derivation:
///
/// - `list<u8>` — element size = alignment = 1; `byte_len =
///   second_slot`, `align = 1`. Single `memory.copy` bulk-move.
/// - utf-8 `string` — same wire as `list<u8>`; the byte-len IS the
///   tagged code-units value under [`StringEncoding::Utf8`].
///
/// R4.2 extends the covered surface to:
///
/// - utf-16 `string` — `byte_len = code_units << 1`, `align = 2`.
///   Target sees the code-unit count unchanged.
/// - latin1+utf16 `string` — branch-free tag-bit arithmetic:
///   `shift = tagged >> 31; align = 1 << shift; code_units =
///   tagged & 0x7FFF_FFFF; byte_len = code_units << shift`. Tag bit
///   passes through verbatim so the target sees the same tagged
///   word it received.
/// - `list<T>` for a trivially-copyable scalar `T` (`u16` / `u32` /
///   `u64` / `s16` / `s32` / `s64` / `f32` / `f64` / `char` and
///   their signed siblings) — `byte_len = count * elem_size`,
///   `align = elem_align`. Element buffer is bulk-copied.
///
/// Still `TODO(M10 R4.N)`:
///
/// - Fused-mode *returns* of a payload-bearing type (mirror
///   `tgt_mem -> realloc(src) -> src_mem` needs a *second* realloc
///   import; today's entry point takes one).
/// - `list<T>` where `T` carries out-of-line data (`list<string>`,
///   `list<list<_>>`, `list<own<_>>`, or aggregates containing any
///   of those) — a per-element marshal loop is needed to copy the
///   sub-payloads and (for `own<_>`) remap resource-handle indices;
///   a bulk `memory.copy` of the header buffer would leave the
///   sub-payloads at source-side addresses.
///
/// # Import contract
///
/// The generated module imports two memories and one core function
/// per named-import slot in `0..=max_func_idx`:
///
/// - Memory `src_memory_idx` — the *source* memory the incoming
///   `(ptr, len)` pair references. Read-only for the adapter's own
///   body; the target may separately observe it if desired.
/// - Memory `tgt_memory_idx` — the *target* memory the payload is
///   copied into. Must be distinct from `src_memory_idx`; a caller
///   asking to copy inside a single memory should use
///   [`generate_lift_adapter`] instead (the flat passthrough is
///   correct there).
/// - Import `realloc_idx` — the target-side realloc, called with
///   `(orig_ptr=0, orig_size=0, align, size)` per `CanonicalABI.md`
///   `store_string_dynamic`. Same shape as the interpreter uses.
///
/// The two memory imports use module name `"wasmcm:adapter-poc"` and
/// item names `"src_mem"` / `"tgt_mem"` — parallel to the
/// `"f0" / "f1" / …` naming for func imports.
///
/// # Errors
///
/// - Same base error surface as [`generate_lift_adapter`] (async,
///   type-idx overflow, unsupported family, unresolved ref).
/// - [`GenError::MemoryModeNotYetImplemented`] for the two R4.N
///   holdouts described above: fused-mode returns of a payload-
///   bearing type, and `list<T>` where `T` itself carries
///   out-of-line data.
/// - [`GenError::UnsupportedFeature`] if `src_memory_idx ==
///   tgt_memory_idx` (fused emission requires two distinct memories;
///   a same-memory fused shape is a passthrough — use
///   [`generate_lift_adapter`]).
///
/// [M10 R4.1]: ../../../docs/decisions/ADR-004-adapter-emission-strategy.md
#[allow(clippy::too_many_arguments)]
pub fn generate_fused_lift_adapter(
    func_ty: &FuncType,
    resolver: &dyn TypeResolver,
    src_memory_idx: u32,
    tgt_memory_idx: u32,
    realloc_idx: u32,
    post_return_idx: Option<u32>,
    core_target_idx: u32,
    string_encoding: StringEncoding,
) -> Result<Vec<u8>, GenError> {
    generate_fused_lift_adapter_impl(
        func_ty,
        resolver,
        FusedOpts {
            src_memory_idx,
            tgt_memory_idx,
            tgt_realloc_idx: realloc_idx,
            src_realloc_idx: None,
            post_return_idx,
            core_target_idx,
            string_encoding,
        },
    )
}

/// Generate a fused canon-lift adapter that also copies a
/// **payload-bearing return** back through source-side memory —
/// [M10 R4.N] holdout 1's landing surface.
///
/// The R4.2 [`generate_fused_lift_adapter`] entry point handles
/// payload-bearing *params* by allocating in `tgt_mem` via
/// `tgt_realloc` and `memory.copy`ing from `src_mem` to `tgt_mem`. It
/// rejects returns of the same shape because the mirror direction
/// (`tgt_mem -> src_mem`) needs a **second** realloc import —
/// `src_realloc` — that its signature does not carry.
///
/// This entry point takes both realloc imports:
///
/// - `tgt_realloc_idx` — used for the param path (host -> guest arg
///   copy destination) exactly as in the R4.2 entry point.
/// - `src_realloc_idx` — used for the return path (guest -> host
///   return copy destination). Called with `(orig_ptr=0, orig_size=0,
///   align, byte_len) -> src_ptr` and the result becomes the first
///   flat slot of the adapter's own return.
///
/// The return-side body is the exact mirror of the param-side body:
/// the target hands back `(tgt_ptr, second_slot)`; the adapter
/// derives `byte_len` / `align` from `second_slot` per the same
/// `CopyPlan` as the param arm, calls `src_realloc(0, 0, align,
/// byte_len)` to allocate in `src_mem`, `memory.copy`s from
/// `src_mem` to `tgt_mem`, and stages `(src_ptr, second_slot)` as
/// the adapter's return.
///
/// Post-return (when declared) is invoked with the *target-side*
/// return values (`(tgt_ptr, second_slot)`) **after** the mirror copy
/// runs so the target-side allocation can be freed cleanly.
///
/// # Covered return shapes
///
/// Every `CopyPlan` the R4.2 param path accepts: `Bytes`
/// (`list<u8>` / utf-8 `string`), `Utf16` string, `Latin1Utf16`
/// string, `List` for trivially-copyable scalar `T`.
///
/// Returns of the R4.N per-element-loop shapes (`ListString`,
/// `list<list<_>>`, `list<own<_>>`) stay [`GenError::UnsupportedAggregate`]
/// / [`GenError::MemoryModeNotYetImplemented`] via the same
/// classifier — the mirror loop would need to walk sub-payloads in
/// reverse (allocating each sub-payload in `src_mem` and rewriting
/// each header row), which is a strictly bigger emission than the
/// R4.N loop the param path landed. Kept sub-heldout with a specific
/// reason for a later round.
///
/// # Errors
///
/// Same base error surface as [`generate_fused_lift_adapter`]
/// (async, type-idx overflow, unsupported family, unresolved ref,
/// same-memory rejection). Additionally rejects
/// `src_realloc_idx == tgt_realloc_idx` with
/// [`GenError::UnsupportedFeature`] — the two directions need
/// distinct realloc imports so a caller cannot accidentally free /
/// overwrite via the wrong side.
///
/// [M10 R4.N]: ../../../docs/decisions/ADR-004-adapter-emission-strategy.md
#[allow(clippy::too_many_arguments)]
pub fn generate_fused_lift_adapter_with_ret(
    func_ty: &FuncType,
    resolver: &dyn TypeResolver,
    src_memory_idx: u32,
    tgt_memory_idx: u32,
    tgt_realloc_idx: u32,
    src_realloc_idx: u32,
    post_return_idx: Option<u32>,
    core_target_idx: u32,
    string_encoding: StringEncoding,
) -> Result<Vec<u8>, GenError> {
    generate_fused_lift_adapter_impl(
        func_ty,
        resolver,
        FusedOpts {
            src_memory_idx,
            tgt_memory_idx,
            tgt_realloc_idx,
            src_realloc_idx: Some(src_realloc_idx),
            post_return_idx,
            core_target_idx,
            string_encoding,
        },
    )
}

/// Bundle the caller-facing config used by both fused entry points
/// so [`generate_fused_lift_adapter_impl`] has one argument to route
/// through instead of a signature-sized tuple.
#[derive(Copy, Clone, Debug)]
struct FusedOpts {
    src_memory_idx: u32,
    tgt_memory_idx: u32,
    tgt_realloc_idx: u32,
    /// `Some(idx)` — the mirror-return path may allocate in `src_mem`
    /// via this realloc. `None` — the entry point rejects any
    /// payload-bearing return up front with an [M10 R4.N] marker
    /// (backward-compat with the pre-R4.N `generate_fused_lift_adapter`
    /// contract).
    ///
    /// [M10 R4.N]: ../../../docs/decisions/ADR-004-adapter-emission-strategy.md
    src_realloc_idx: Option<u32>,
    post_return_idx: Option<u32>,
    core_target_idx: u32,
    string_encoding: StringEncoding,
}

#[allow(clippy::too_many_lines)]
fn generate_fused_lift_adapter_impl(
    func_ty: &FuncType,
    resolver: &dyn TypeResolver,
    opts: FusedOpts,
) -> Result<Vec<u8>, GenError> {
    if func_ty.is_async {
        return Err(GenError::UnsupportedFeature { reason: "async lift" });
    }
    if opts.src_memory_idx == opts.tgt_memory_idx {
        return Err(GenError::UnsupportedFeature {
            reason: "fused emission requires distinct src/tgt memory imports; \
                     use generate_lift_adapter for same-memory shapes",
        });
    }
    if opts.post_return_idx == Some(opts.core_target_idx) {
        return Err(GenError::TargetAndPostReturnCollide { idx: opts.core_target_idx });
    }
    if let Some(src_r) = opts.src_realloc_idx {
        if src_r == opts.tgt_realloc_idx {
            return Err(GenError::UnsupportedFeature {
                reason: "src_realloc_idx and tgt_realloc_idx must be distinct — \
                         both directions need their own realloc import to avoid \
                         accidentally freeing / overwriting via the wrong side",
            });
        }
    }

    // Fused-mode eligibility screen: every param must be in the
    // covered surface (any scalar / plain aggregate, one of the R4.1
    // / R4.2 memory-mode shapes, or the R4.N per-element `ListString`
    // shape). One `TODO(M10 R4.N)` per deferred shape reports which
    // arm needs the follow-up.
    let mut param_plans: Vec<FusedParamPlan> = Vec::with_capacity(func_ty.params.len());
    for (_, ty) in &func_ty.params {
        param_plans.push(classify_fused_param(ty, resolver, opts.string_encoding)?);
    }

    // Result-plan classification. When src_realloc_idx is None we
    // reject any payload-bearing return with the historical R4.N
    // marker (backward-compat with the pre-R4.N
    // `generate_fused_lift_adapter` contract). When it is present we
    // accept the bulk-copy shapes (`Bytes` / `Utf16` / `Latin1Utf16`
    // / `List`) and route them through the mirror-copy return path
    // emitted below. Per-element-loop shapes (`ListString`, and the
    // sub-heldout `list<list<_>>` / `list<own<_>>` families the
    // classifier rejects up front) stay sub-heldout for returns —
    // the mirror direction of a per-element loop is a strictly
    // bigger emission (element addresses have to be rewritten in
    // reverse into `src_mem`), so we stop at bulk-copy returns.
    let result_plan: Option<FusedParamPlan> = match &func_ty.result {
        None => None,
        Some(rty) => Some(classify_fused_param(rty, resolver, opts.string_encoding)?),
    };
    if let Some(rp) = &result_plan {
        match rp {
            FusedParamPlan::Passthrough { .. } => {}
            FusedParamPlan::Copy(cp) => match cp {
                CopyPlan::Bytes | CopyPlan::Utf16 | CopyPlan::Latin1Utf16 | CopyPlan::List { .. } => {
                    if opts.src_realloc_idx.is_none() {
                        return Err(GenError::MemoryModeNotYetImplemented {
                            reason: "TODO(M10 R4.N): fused-mode return of string / list<T> \
                                     needs a source-side realloc import + a mirror memory.copy \
                                     (tgt_mem -> src_mem); use generate_fused_lift_adapter_with_ret \
                                     which carries the src_realloc_idx",
                        });
                    }
                }
                CopyPlan::ListString => {
                    return Err(GenError::MemoryModeNotYetImplemented {
                        reason: "TODO(M10 R4.N-holdout): fused-mode return of list<string> would \
                                 need to walk the header rows in reverse into src_mem — each row \
                                 needs its own src_realloc + memory.copy for the sub-payload \
                                 before the header row can be rewritten. Bulk-copy returns are \
                                 covered by generate_fused_lift_adapter_with_ret; the per-element \
                                 mirror loop stays R4.N",
                    });
                }
            },
        }
    }

    let FlatShape {
        params: flat_params_wasm,
        results: flat_results_wasm,
    } = flatten_shape(func_ty, resolver)?;

    let (types, indices, realloc_ty_idx) = build_type_section_fused(
        &flat_params_wasm,
        &flat_results_wasm,
        opts.post_return_idx.is_some(),
    );
    let imports = build_import_section_fused(
        &indices,
        realloc_ty_idx,
        opts.core_target_idx,
        opts.post_return_idx,
        opts.tgt_realloc_idx,
        opts.src_realloc_idx,
        opts.src_memory_idx,
        opts.tgt_memory_idx,
    );
    let max_func_idx = core::cmp::max(
        core::cmp::max(opts.core_target_idx, opts.post_return_idx.unwrap_or(0)),
        core::cmp::max(opts.tgt_realloc_idx, opts.src_realloc_idx.unwrap_or(0)),
    );
    let adapter_func_idx = max_func_idx
        .checked_add(1)
        .ok_or(GenError::UnsupportedFeature { reason: "func index space overflow" })?;

    let mut functions = FunctionSection::new();
    functions.function(indices.adapter);

    let codes = build_code_section_fused(
        &flat_params_wasm,
        &flat_results_wasm,
        &param_plans,
        result_plan.as_ref(),
        opts.core_target_idx,
        opts.post_return_idx,
        opts.tgt_realloc_idx,
        opts.src_realloc_idx,
        // Memory *indices* — memory imports occupy the two lowest
        // memory-space slots in the module we emit, in the order
        // `build_import_section_fused` declares them.
        /* src memory space idx */ 0,
        /* tgt memory space idx */ 1,
    )?;

    let mut exports = ExportSection::new();
    exports.export("adapter", ExportKind::Func, adapter_func_idx);

    let mut module = Module::new();
    module.section(&types);
    module.section(&imports);
    module.section(&functions);
    module.section(&exports);
    module.section(&codes);
    Ok(module.finish())
}

/// Per-param strategy the fused emitter uses.
///
/// Every `Copy(_)` variant emits the same skeleton — derive `byte_len`
/// and `align` from the two-slot `(src_ptr, second_slot)` wire,
/// `realloc(0, 0, align, byte_len) -> tgt_ptr`, `memory.copy` from
/// `src_mem` to `tgt_mem`, and stage `(tgt_ptr, second_slot)` for the
/// target call. Only the `byte_len` / `align` derivation differs
/// between the variants.
#[derive(Debug, Clone, Copy)]
enum FusedParamPlan {
    /// Scalar / plain aggregate — flat-passthrough. No memory ops
    /// emitted for this param.
    Passthrough { flat_slots: u32 },
    /// One of the memory-copy shapes.
    Copy(CopyPlan),
}

/// The `byte_len` / `align` derivation used inside a `Copy`.
#[derive(Debug, Clone, Copy)]
enum CopyPlan {
    /// `list<u8>` or utf-8 `string`: the second flat slot IS the
    /// byte length; `align = 1`. R4.1's original landing surface.
    Bytes,
    /// utf-16 `string`: the second flat slot is a code-unit count;
    /// `byte_len = code_units * 2`, `align = 2`. Passed verbatim to
    /// the target (the target sees the code-unit count, not the
    /// byte length). Landed in R4.2.
    Utf16,
    /// `latin1+utf16` `string`: the second flat slot is a tagged
    /// code-units word (bit-31 = 1 -> utf-16 branch, else latin-1).
    /// `align` and `byte_len` are derived at runtime via
    /// branch-free arithmetic (`shift = tagged >> 31`;
    /// `align = 1 << shift`; `code_units = tagged & 0x7FFF_FFFF`;
    /// `byte_len = code_units << shift`). The tagged word passes
    /// through to the target unchanged so the target sees the same
    /// tag bit it received. Landed in R4.2.
    Latin1Utf16,
    /// `list<T>` for a trivially-copyable `T` (scalar prim other
    /// than string / error-context): the second flat slot is the
    /// element count; `byte_len = count * elem_size`, `align =
    /// elem_align`. Landed in R4.2.
    ///
    /// Element types that themselves carry out-of-line data
    /// (`list<string>`, `list<list<_>>`, `list<own<_>>`, or lists
    /// of aggregates containing any of those) stay
    /// `TODO(M10 R4.N)` — a per-element marshal loop is needed to
    /// copy the sub-payloads and (for `own`) remap resource-handle
    /// indices, neither of which a bulk `memory.copy` covers.
    List { elem_size: u32, elem_align: u32 },
    /// `list<string>` with `StringEncoding::Utf8` — R4.N holdout 2's
    /// landing shape. Each header row is `[i32 sub_ptr, i32
    /// byte_len]` (8 bytes, align 4); the emitter walks the header
    /// buffer in `src_mem`, for each row calls
    /// `tgt_realloc(0, 0, 1, byte_len)` to allocate the sub-payload
    /// in `tgt_mem`, `memory.copy`s the sub-payload bytes, and writes
    /// the target-side row `[tgt_sub_ptr, byte_len]` into the target
    /// header buffer. The outer header buffer itself is allocated via
    /// `tgt_realloc(0, 0, 4, count * 8)` before the loop.
    ///
    /// The non-utf-8 encodings (`Utf16`, `Latin1Utf16`) stay
    /// [M10 R4.N-holdout] — the per-element `byte_len` derivation
    /// differs (utf-16 shifts, tag-bit demux) and the write-back of
    /// the header row would need to preserve the tag bit, which adds
    /// enough shape to warrant its own round.
    ///
    /// [M10 R4.N-holdout]: ../../../docs/decisions/ADR-004-adapter-emission-strategy.md
    ListString,
}

fn classify_fused_param(
    ty: &ValType,
    resolver: &dyn TypeResolver,
    string_encoding: StringEncoding,
) -> Result<FusedParamPlan, GenError> {
    // Reject the deferred value families up front — same shape as
    // the R1 path so callers get identical error surfaces on the
    // deferred arms.
    let flat = flatten_val_type(ty, resolver)?;
    #[allow(clippy::cast_possible_truncation)]
    let flat_slots = flat.len() as u32;

    if is_string_prim(ty, resolver) {
        return Ok(FusedParamPlan::Copy(match string_encoding {
            StringEncoding::Utf8 => CopyPlan::Bytes,
            StringEncoding::Utf16 => CopyPlan::Utf16,
            StringEncoding::Latin1Utf16 => CopyPlan::Latin1Utf16,
        }));
    }
    if let Some(elem_ty) = list_element_type(ty, resolver) {
        // Element classification order matters — check the covered
        // out-of-line shape (`list<string>` under utf-8) BEFORE the
        // trivially-copyable-layout fallthrough, since strings do
        // not satisfy `trivially_copyable_layout`.
        if is_string_prim(elem_ty, resolver) {
            return match string_encoding {
                StringEncoding::Utf8 => Ok(FusedParamPlan::Copy(CopyPlan::ListString)),
                StringEncoding::Utf16 | StringEncoding::Latin1Utf16 => {
                    Err(GenError::MemoryModeNotYetImplemented {
                        reason: "TODO(M10 R4.N-holdout): list<string> for utf-16 / \
                                 latin1+utf16 encodings needs per-element byte_len \
                                 derivation matching the top-level Utf16 / Latin1Utf16 \
                                 arithmetic + tag-bit-preserving header write-back; \
                                 only utf-8 list<string> is landed in the R4.N \
                                 per-element loop",
                    })
                }
            };
        }
        // list<list<_>> — sub-heldout with a specific reason. The
        // header row would be `[i32 sub_ptr, i32 sub_count]` (same
        // shape as list<string>), but the per-row inner-list copy
        // needs the same emission machinery recursively, which the
        // current single-pass emitter does not expose.
        if list_element_type(elem_ty, resolver).is_some() {
            return Err(GenError::MemoryModeNotYetImplemented {
                reason: "TODO(M10 R4.N-holdout): list<list<T>> needs a recursive per-element \
                         marshal loop — each row is [i32 sub_ptr, i32 sub_count] with the \
                         sub-list itself carrying an out-of-line element buffer. The R4.N \
                         emitter lands the flat and list<string> loops but not recursive \
                         invocation; extending it means letting the emitter reference-emit \
                         its own inner loop per element type",
            });
        }
        // list<own<T>> / list<borrow<T>> — sub-heldout with a
        // specific reason. Each header row is a single `i32` handle
        // in the *source* instance's resource table. The per-element
        // loop needs to mint a fresh handle in the *target*
        // instance's table (or forward a `borrow`) — which is a
        // runtime-side operation with no core-wasm equivalent, so
        // the adapter would need a new imported "handle_remap"
        // primitive the runtime does not yet expose.
        if is_handle_element(elem_ty, resolver) {
            return Err(GenError::MemoryModeNotYetImplemented {
                reason: "TODO(M10 R4.N-holdout): list<own<T>> / list<borrow<T>> needs a \
                         host-side `handle_remap(src_handle) -> tgt_handle` primitive that \
                         mints a fresh entry in the target instance's resource table — \
                         no core-wasm memory op covers this. Land the runtime-side \
                         handle-remap import first, then wire a per-element loop that \
                         reads src_handle, calls the import, and writes tgt_handle",
            });
        }
        // `list<u8>` collapses to the R4.1 `Bytes` shape (elem_size
        // = elem_align = 1) — same encoded skeleton as utf-8 string.
        // Every other trivially-copyable element type resolves to
        // its natural (size, align) pair and goes through the
        // `CopyPlan::List` arm (same skeleton, non-unit
        // elem_size / elem_align).
        return match trivially_copyable_layout(elem_ty, resolver) {
            Some((1, 1)) => Ok(FusedParamPlan::Copy(CopyPlan::Bytes)),
            Some((elem_size, elem_align)) => {
                Ok(FusedParamPlan::Copy(CopyPlan::List { elem_size, elem_align }))
            }
            None => Err(GenError::MemoryModeNotYetImplemented {
                reason: "TODO(M10 R4.N-holdout): fused-mode list<T> for a T that carries \
                         out-of-line data (record / tuple / variant of payload-bearing \
                         leaves) needs a per-element marshal loop specialised to T's \
                         layout; R4.N lands the list<string> subcase only",
            }),
        };
    }
    Ok(FusedParamPlan::Passthrough { flat_slots })
}

/// If `ty` names a `list<T>`, return `T`. `None` for every other
/// shape (scalars, non-list aggregates, unresolved refs).
fn list_element_type<'a>(ty: &ValType, resolver: &'a dyn TypeResolver) -> Option<&'a ValType> {
    let ValType::Ref(idx) = ty else { return None };
    let def = resolver.resolve(*idx)?;
    let DefValType::List(elem) = def else { return None };
    Some(elem.as_ref())
}

/// Layout pair `(size, align)` for a value type whose in-memory
/// representation is a bulk-copyable byte range — no out-of-line
/// payloads, no resource-handle indices needing remap.
///
/// R4.2 covers the scalar-prim leaves. Aggregates (records / tuples
/// of trivially-copyable leaves) would extend this cleanly by
/// recursing through the type table and consulting
/// `wasmcm_canonical::size_of_record` /
/// `wasmcm_canonical::alignment_of_record`; that expansion stays
/// R4.N because it needs additional resolver walks the current
/// classifier does not exercise.
fn trivially_copyable_layout(
    ty: &ValType,
    resolver: &dyn TypeResolver,
) -> Option<(u32, u32)> {
    match ty {
        ValType::Prim(p) => trivially_copyable_prim(*p),
        // A `ValType::Ref` that resolves to a `DefValType::Prim` — the
        // canonical form of a user-defined type-alias `type X = u32`
        // — should behave identically to the bare prim, so unwrap
        // one level of type alias.
        ValType::Ref(idx) => match resolver.resolve(*idx)? {
            DefValType::Prim(p) => trivially_copyable_prim(*p),
            _ => None,
        },
    }
}

fn trivially_copyable_prim(p: PrimValType) -> Option<(u32, u32)> {
    match p {
        PrimValType::String | PrimValType::ErrorContext => None,
        _ => Some((size_of(&p), alignment(&p))),
    }
}

/// `true` for a value type that resolves to a `DefValType::Own(_)`
/// or `DefValType::Borrow(_)` — the two resource-handle shapes.
/// Used by [`classify_fused_param`] to sub-hold-out `list<own<T>>`
/// / `list<borrow<T>>` with a specific reason.
fn is_handle_element(ty: &ValType, resolver: &dyn TypeResolver) -> bool {
    let ValType::Ref(idx) = ty else { return false };
    matches!(
        resolver.resolve(*idx),
        Some(DefValType::Own(_) | DefValType::Borrow(_))
    )
}

fn is_string_prim(ty: &ValType, resolver: &dyn TypeResolver) -> bool {
    match ty {
        ValType::Prim(PrimValType::String) => true,
        ValType::Prim(_) => false,
        ValType::Ref(idx) => matches!(
            resolver.resolve(*idx),
            Some(DefValType::Prim(PrimValType::String))
        ),
    }
}

/// Type-section builder for fused emission. Appends a
/// `(i32,i32,i32,i32) -> i32` realloc type to the base set built by
/// [`build_type_section`] so the realloc import can be typed
/// correctly (a distinct signature from the target / post-return
/// / filler slots).
fn build_type_section_fused(
    flat_params: &[WasmValType],
    flat_results: &[WasmValType],
    has_post_return: bool,
) -> (TypeSection, TypeIndices, u32) {
    let (mut types, indices) =
        build_type_section(flat_params, flat_results, has_post_return);
    // Realloc goes last so the base indices stay stable.
    let realloc_ty_idx = if has_post_return { 4u32 } else { 3u32 };
    types.ty().function(
        [WasmValType::I32, WasmValType::I32, WasmValType::I32, WasmValType::I32],
        [WasmValType::I32],
    );
    (types, indices, realloc_ty_idx)
}

#[allow(clippy::too_many_arguments)]
fn build_import_section_fused(
    indices: &TypeIndices,
    realloc_ty_idx: u32,
    core_target_idx: u32,
    post_return_idx: Option<u32>,
    tgt_realloc_idx: u32,
    src_realloc_idx: Option<u32>,
    src_memory_idx: u32,
    tgt_memory_idx: u32,
) -> ImportSection {
    // Memory imports come FIRST so their memory-space indices are 0
    // and 1 — matches the constants `build_code_section_fused` uses
    // for `memory.copy`'s src / dst operands.
    let mut imports = ImportSection::new();
    let mem_ty = MemoryType {
        minimum: 1,
        maximum: None,
        memory64: false,
        shared: false,
        page_size_log2: None,
    };
    imports.import("wasmcm:adapter-poc", "src_mem", EntityType::Memory(mem_ty));
    imports.import("wasmcm:adapter-poc", "tgt_mem", EntityType::Memory(mem_ty));
    let _ = (src_memory_idx, tgt_memory_idx);
    let max_func_idx = core::cmp::max(
        core::cmp::max(core_target_idx, post_return_idx.unwrap_or(0)),
        core::cmp::max(tgt_realloc_idx, src_realloc_idx.unwrap_or(0)),
    );
    for i in 0..=max_func_idx {
        let ty_idx = if i == core_target_idx {
            indices.target
        } else if Some(i) == post_return_idx {
            indices.post_return.unwrap_or(indices.filler)
        } else if i == tgt_realloc_idx || Some(i) == src_realloc_idx {
            realloc_ty_idx
        } else {
            indices.filler
        };
        let name = format!("f{i}");
        imports.import("wasmcm:adapter-poc", &name, EntityType::Function(ty_idx));
    }
    imports
}

/// Index of the first per-slot scratch local. Threaded through as a
/// named helper so the two derived-local index expressions read the
/// same way as the later `first_scratch_param_idx` assignment.
const fn first_scratch_param_idx_of(total_flat_params: u32) -> u32 {
    total_flat_params
}

/// Emit the byte-length derivation for a `Copy` param whose second
/// flat slot is not itself the byte length. No-op for
/// [`CopyPlan::Bytes`]. Writes the computed byte length into
/// `tmp_byte_len_idx` (which the caller has arranged to exist for
/// every arm that returns via this helper).
fn emit_derived_byte_len(
    f: &mut Function,
    cp: CopyPlan,
    second_slot_local: u32,
    tmp_byte_len_idx: Option<u32>,
    tmp_align_idx: Option<u32>,
) {
    match cp {
        CopyPlan::Bytes => {}
        CopyPlan::Utf16 => {
            // byte_len = code_units << 1
            let bl_idx = tmp_byte_len_idx.expect("tmp_byte_len allocated for Utf16 plan");
            f.instruction(&Instruction::LocalGet(second_slot_local));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::LocalSet(bl_idx));
        }
        CopyPlan::Latin1Utf16 => {
            // shift = tagged >> 31  (0 or 1)
            // align = 1 << shift    (1 or 2)
            // code_units = tagged & 0x7FFF_FFFF
            // byte_len = code_units << shift
            let bl_idx = tmp_byte_len_idx.expect("tmp_byte_len allocated for Latin1Utf16");
            let al_idx = tmp_align_idx.expect("tmp_align allocated for Latin1Utf16");

            // align = 1 << (tagged >> 31)
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::LocalGet(second_slot_local));
            f.instruction(&Instruction::I32Const(31));
            f.instruction(&Instruction::I32ShrU);
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::LocalSet(al_idx));

            // byte_len = (tagged & 0x7FFF_FFFF) << (tagged >> 31)
            f.instruction(&Instruction::LocalGet(second_slot_local));
            f.instruction(&Instruction::I32Const(0x7FFF_FFFF));
            f.instruction(&Instruction::I32And);
            f.instruction(&Instruction::LocalGet(second_slot_local));
            f.instruction(&Instruction::I32Const(31));
            f.instruction(&Instruction::I32ShrU);
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::LocalSet(bl_idx));
        }
        CopyPlan::List { elem_size, .. } => {
            // byte_len = count * elem_size
            let bl_idx = tmp_byte_len_idx.expect("tmp_byte_len allocated for List plan");
            f.instruction(&Instruction::LocalGet(second_slot_local));
            #[allow(clippy::cast_possible_wrap)]
            f.instruction(&Instruction::I32Const(elem_size as i32));
            f.instruction(&Instruction::I32Mul);
            f.instruction(&Instruction::LocalSet(bl_idx));
        }
        CopyPlan::ListString => {
            // byte_len = count * 8 (each header row is [i32 ptr, i32 len]).
            let bl_idx =
                tmp_byte_len_idx.expect("tmp_byte_len allocated for ListString plan");
            f.instruction(&Instruction::LocalGet(second_slot_local));
            f.instruction(&Instruction::I32Const(3));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::LocalSet(bl_idx));
        }
    }
}

/// Push `align` onto the stack for a `Copy` param. `Bytes` / `Utf16`
/// / `List` push a compile-time constant; `Latin1Utf16` reads the
/// runtime-derived value out of `tmp_align_idx`.
fn emit_push_align(f: &mut Function, cp: CopyPlan, tmp_align_idx: Option<u32>) {
    match cp {
        CopyPlan::Bytes => f.instruction(&Instruction::I32Const(1)),
        CopyPlan::Utf16 => f.instruction(&Instruction::I32Const(2)),
        CopyPlan::Latin1Utf16 => f.instruction(&Instruction::LocalGet(
            tmp_align_idx.expect("tmp_align allocated for Latin1Utf16"),
        )),
        #[allow(clippy::cast_possible_wrap)]
        CopyPlan::List { elem_align, .. } => {
            f.instruction(&Instruction::I32Const(elem_align as i32))
        }
        // Header row alignment for `[i32, i32]` is 4.
        CopyPlan::ListString => f.instruction(&Instruction::I32Const(4)),
    };
}

/// Push `byte_len` onto the stack for a `Copy` param. `Bytes` reads
/// the raw second flat slot; the others read the pre-computed value
/// out of `tmp_byte_len_idx`.
fn emit_push_byte_len(
    f: &mut Function,
    cp: CopyPlan,
    second_slot_local: u32,
    tmp_byte_len_idx: Option<u32>,
) {
    match cp {
        CopyPlan::Bytes => f.instruction(&Instruction::LocalGet(second_slot_local)),
        _ => f.instruction(&Instruction::LocalGet(
            tmp_byte_len_idx.expect("tmp_byte_len allocated for non-Bytes plan"),
        )),
    };
}

/// Per-`Copy` scratch requirement for the derived-arith locals.
///
/// `tmp_byte_len` is written by every non-`Bytes` arm; `tmp_align`
/// is written by `Latin1Utf16` alone. `ListString` reuses
/// `tmp_byte_len` for the outer header-buffer allocation but keeps
/// per-row payload lengths in its own scratch (see [`ListStringSlots`]).
fn copy_plan_needs(cp: CopyPlan) -> (bool, bool) {
    match cp {
        CopyPlan::Bytes => (false, false),
        CopyPlan::Utf16 | CopyPlan::List { .. } | CopyPlan::ListString => (true, false),
        CopyPlan::Latin1Utf16 => (true, true),
    }
}

/// Extra scratch locals the R4.N `list<string>` per-element loop
/// uses. Only one `ListString` param can be actively looping at a
/// time (params are staged sequentially), so all `ListString`
/// params in a func share these five slots.
///
/// Layout when allocated:
/// - `i`         — loop counter
/// - `row_off`   — `i * 8` byte offset of the current header row
/// - `sub_src`   — source-side sub-payload pointer for the current row
/// - `sub_len`   — sub-payload byte length for the current row
/// - `sub_tgt`   — target-side sub-payload pointer (`tgt_realloc` result)
#[derive(Copy, Clone, Debug)]
struct ListStringSlots {
    i: u32,
    row_off: u32,
    sub_src: u32,
    sub_len: u32,
    sub_tgt: u32,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn build_code_section_fused(
    flat_params: &[WasmValType],
    flat_results: &[WasmValType],
    param_plans: &[FusedParamPlan],
    result_plan: Option<&FusedParamPlan>,
    core_target_idx: u32,
    post_return_idx: Option<u32>,
    tgt_realloc_idx: u32,
    src_realloc_idx: Option<u32>,
    src_mem_space_idx: u32,
    tgt_mem_space_idx: u32,
) -> Result<CodeSection, GenError> {
    // Derived-arith needs from params AND (when present) the return
    // plan — both directions share `tmp_byte_len_idx` / `tmp_align_idx`
    // since they are used point-in-time (once at param stage, once at
    // return derive). Combine with a plain fold.
    let (mut needs_byte_len, mut needs_align) = param_plans
        .iter()
        .fold((false, false), |(bl, al), p| match p {
            FusedParamPlan::Copy(cp) => {
                let (bl2, al2) = copy_plan_needs(*cp);
                (bl || bl2, al || al2)
            }
            FusedParamPlan::Passthrough { .. } => (bl, al),
        });
    let ret_copy_plan: Option<CopyPlan> = match result_plan {
        Some(FusedParamPlan::Copy(cp)) => Some(*cp),
        _ => None,
    };
    if let Some(cp) = ret_copy_plan {
        let (bl2, al2) = copy_plan_needs(cp);
        needs_byte_len = needs_byte_len || bl2;
        needs_align = needs_align || al2;
    }
    // R4.N mirror-copy returns need a scratch to hold the src-side
    // pointer between the `src_realloc` call and the adapter's final
    // return push. Bulk-copy shapes only — `ListString` returns
    // stay sub-heldout upstream in the classifier.
    let need_ret_src_ptr_local = matches!(
        ret_copy_plan,
        Some(CopyPlan::Bytes | CopyPlan::Utf16 | CopyPlan::Latin1Utf16 | CopyPlan::List { .. })
    );
    let any_list_string_param = param_plans
        .iter()
        .any(|p| matches!(p, FusedParamPlan::Copy(CopyPlan::ListString)));

    let total_flat_params: u32 =
        u32::try_from(flat_params.len()).map_err(|_| GenError::UnsupportedFeature {
            reason: "too many flat params",
        })?;

    // Result scratch: whenever the target's flat return is non-empty
    // AND either post-return needs to see the raw return, or the
    // return-mirror-copy needs to save the tgt-side ptr before the
    // src-side realloc runs. Both conditions materialise the same
    // set of per-slot i32 locals.
    let need_result_locals = !flat_results.is_empty()
        && (post_return_idx.is_some() || ret_copy_plan.is_some());

    let mut locals: Vec<(u32, WasmValType)> = Vec::new();
    // Per-param scratch: one local per flat slot, grouped by type in
    // wire order.
    {
        let mut run_ty: Option<WasmValType> = None;
        let mut run_count: u32 = 0;
        for &ty in flat_params {
            match run_ty {
                Some(t) if t == ty => run_count += 1,
                _ => {
                    if let Some(t) = run_ty {
                        locals.push((run_count, t));
                    }
                    run_ty = Some(ty);
                    run_count = 1;
                }
            }
        }
        if let (Some(t), c) = (run_ty, run_count) {
            if c > 0 {
                locals.push((c, t));
            }
        }
    }
    // Derived-arith locals live between the param-scratch block and
    // the result-scratch block so param / result index math stays a
    // single delta. All derived locals are `i32`.
    let first_scratch_param_idx = first_scratch_param_idx_of(total_flat_params);
    let mut n_derived: u32 = 0;
    let tmp_byte_len_idx = if needs_byte_len {
        let idx = first_scratch_param_idx + total_flat_params + n_derived;
        n_derived += 1;
        Some(idx)
    } else {
        None
    };
    let tmp_align_idx = if needs_align {
        let idx = first_scratch_param_idx + total_flat_params + n_derived;
        n_derived += 1;
        Some(idx)
    } else {
        None
    };
    let ret_src_ptr_local = if need_ret_src_ptr_local {
        let idx = first_scratch_param_idx + total_flat_params + n_derived;
        n_derived += 1;
        Some(idx)
    } else {
        None
    };
    let list_string_slots = if any_list_string_param {
        let base = first_scratch_param_idx + total_flat_params + n_derived;
        let slots = ListStringSlots {
            i: base,
            row_off: base + 1,
            sub_src: base + 2,
            sub_len: base + 3,
            sub_tgt: base + 4,
        };
        n_derived += 5;
        Some(slots)
    } else {
        None
    };
    if n_derived > 0 {
        // One run of i32 locals — cheap to append; wasm-encoder does
        // not merge runs across separate `locals` entries but the
        // extra bytes are negligible.
        locals.push((n_derived, WasmValType::I32));
    }

    if need_result_locals {
        let mut run_ty: Option<WasmValType> = None;
        let mut run_count: u32 = 0;
        for &ty in flat_results {
            match run_ty {
                Some(t) if t == ty => run_count += 1,
                _ => {
                    if let Some(t) = run_ty {
                        locals.push((run_count, t));
                    }
                    run_ty = Some(ty);
                    run_count = 1;
                }
            }
        }
        if let (Some(t), c) = (run_ty, run_count) {
            if c > 0 {
                locals.push((c, t));
            }
        }
    }
    let first_result_local_idx = first_scratch_param_idx + total_flat_params + n_derived;

    let mut f = Function::new(locals);

    // Stage each param into its scratch slots.
    let mut src_slot_cursor: u32 = 0; // walks the incoming flat params
    let mut scratch_cursor: u32 = first_scratch_param_idx;
    for plan in param_plans {
        match plan {
            FusedParamPlan::Passthrough { flat_slots } => {
                for _ in 0..*flat_slots {
                    f.instruction(&Instruction::LocalGet(src_slot_cursor));
                    f.instruction(&Instruction::LocalSet(scratch_cursor));
                    src_slot_cursor += 1;
                    scratch_cursor += 1;
                }
            }
            FusedParamPlan::Copy(cp) => {
                // Two flat slots: (src_ptr, second_slot). The second
                // slot's semantic (byte length, code-unit count,
                // tagged units, element count) depends on `cp` and is
                // fed through the plan-specific arithmetic below; the
                // target always sees it verbatim.
                let src_ptr_local = src_slot_cursor;
                let second_slot_local = src_slot_cursor + 1;
                let tgt_ptr_scratch = scratch_cursor;
                let tgt_second_scratch = scratch_cursor + 1;
                src_slot_cursor += 2;
                scratch_cursor += 2;

                // 1. Derive byte_len / align according to the plan.
                //    Stash byte_len into `tmp_byte_len_idx` for every
                //    non-Bytes arm (including `ListString`, where it
                //    holds the outer header-buffer byte length =
                //    count * 8); leave the Bytes arm alone (it reads
                //    the raw second slot).
                emit_derived_byte_len(
                    &mut f,
                    *cp,
                    second_slot_local,
                    tmp_byte_len_idx,
                    tmp_align_idx,
                );

                // 2. Call tgt_realloc(0, 0, align, byte_len) -> tgt_ptr.
                //    For ListString this allocates the header buffer;
                //    per-row payload allocs happen inside the loop below.
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::I32Const(0));
                emit_push_align(&mut f, *cp, tmp_align_idx);
                emit_push_byte_len(&mut f, *cp, second_slot_local, tmp_byte_len_idx);
                f.instruction(&Instruction::Call(tgt_realloc_idx));
                f.instruction(&Instruction::LocalSet(tgt_ptr_scratch));

                if matches!(cp, CopyPlan::ListString) {
                    // 3. Per-element marshal loop.
                    let ls = list_string_slots
                        .expect("ListStringSlots allocated when any ListString param");
                    emit_list_string_loop(
                        &mut f,
                        src_ptr_local,
                        second_slot_local,
                        tgt_ptr_scratch,
                        tgt_realloc_idx,
                        src_mem_space_idx,
                        tgt_mem_space_idx,
                        ls,
                    );
                } else {
                    // 3. Bulk memory.copy dst=tgt_mem src=src_mem
                    //      dst_addr = tgt_ptr
                    //      src_addr = src_ptr
                    //      count    = byte_len
                    f.instruction(&Instruction::LocalGet(tgt_ptr_scratch));
                    f.instruction(&Instruction::LocalGet(src_ptr_local));
                    emit_push_byte_len(&mut f, *cp, second_slot_local, tmp_byte_len_idx);
                    f.instruction(&Instruction::MemoryCopy {
                        src_mem: src_mem_space_idx,
                        dst_mem: tgt_mem_space_idx,
                    });
                }
                // A no-op suppress-unused so a future round adding
                // per-byte MemArg validation can find the reference.
                let _ = MemArg {
                    offset: 0,
                    align: 0,
                    memory_index: tgt_mem_space_idx,
                };

                // 4. Stage second_slot verbatim (target sees the
                //    original tagged/count word, not the derived
                //    byte length).
                f.instruction(&Instruction::LocalGet(second_slot_local));
                f.instruction(&Instruction::LocalSet(tgt_second_scratch));
            }
        }
    }

    // Push staged params in declaration order and call the target.
    for i in 0..total_flat_params {
        f.instruction(&Instruction::LocalGet(first_scratch_param_idx + i));
    }
    f.instruction(&Instruction::Call(core_target_idx));

    // Fold the return values into locals when we need them for either
    // post-return or the mirror-copy return path. `flat_results` is
    // laid out slot-i-first-off-the-stack (multi-value returns come
    // off the stack top-first); LocalSet in reverse order stashes
    // them into locals in declaration order.
    let result_count = u32::try_from(flat_results.len()).map_err(|_| {
        GenError::UnsupportedFeature { reason: "too many flat results" }
    })?;
    if need_result_locals {
        for i in (0..result_count).rev() {
            f.instruction(&Instruction::LocalSet(first_result_local_idx + i));
        }
    }

    // R4.N mirror-copy return path. The target handed back a
    // (tgt_ptr, second_slot) pair where `tgt_ptr` lives in `tgt_mem`
    // and `second_slot` carries the same encoding as the param path
    // (byte_len / code_units / tagged / count). We reallocate in
    // `src_mem` via `src_realloc`, `memory.copy` the payload from
    // `tgt_mem` to `src_mem`, and rewrite the first return slot
    // in-place so the adapter's own return carries the src-side ptr.
    // Sequence matters: the mirror copy runs BEFORE post-return so
    // post-return's cleanup cannot invalidate the source bytes we
    // are about to `memory.copy` out of `tgt_mem`.
    if let Some(cp) = ret_copy_plan {
        let src_r = src_realloc_idx
            .expect("src_realloc_idx present whenever return plan is Copy");
        let ret_tgt_ptr_local = first_result_local_idx;
        let ret_second_slot_local = first_result_local_idx + 1;
        let src_ptr_local = ret_src_ptr_local
            .expect("ret_src_ptr_local allocated for bulk-copy return");

        // 1. Derive byte_len (and align, for Latin1Utf16) from the
        //    returned second slot.
        emit_derived_byte_len(
            &mut f,
            cp,
            ret_second_slot_local,
            tmp_byte_len_idx,
            tmp_align_idx,
        );
        // 2. src_realloc(0, 0, align, byte_len) -> src_ptr
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Const(0));
        emit_push_align(&mut f, cp, tmp_align_idx);
        emit_push_byte_len(&mut f, cp, ret_second_slot_local, tmp_byte_len_idx);
        f.instruction(&Instruction::Call(src_r));
        f.instruction(&Instruction::LocalSet(src_ptr_local));
        // 3. memory.copy dst=src_mem src=tgt_mem
        //      dst_addr = src_ptr
        //      src_addr = ret_tgt_ptr
        //      count    = byte_len
        f.instruction(&Instruction::LocalGet(src_ptr_local));
        f.instruction(&Instruction::LocalGet(ret_tgt_ptr_local));
        emit_push_byte_len(&mut f, cp, ret_second_slot_local, tmp_byte_len_idx);
        f.instruction(&Instruction::MemoryCopy {
            src_mem: tgt_mem_space_idx,
            dst_mem: src_mem_space_idx,
        });
    }

    if let Some(pr_idx) = post_return_idx {
        if need_result_locals {
            // Post-return sees the TARGET-side return values (the
            // original tgt_ptr, not the src_ptr the adapter will
            // hand back). Push them in declaration order.
            for i in 0..result_count {
                f.instruction(&Instruction::LocalGet(first_result_local_idx + i));
            }
            f.instruction(&Instruction::Call(pr_idx));
        } else {
            f.instruction(&Instruction::Call(pr_idx));
        }
    }

    // Final adapter return.
    if need_result_locals {
        if ret_copy_plan.is_some() {
            // Bulk-copy return: adapter's first return slot is the
            // src-side ptr; the remaining slot(s) pass through
            // verbatim.
            let src_ptr_local = ret_src_ptr_local
                .expect("ret_src_ptr_local allocated for bulk-copy return");
            f.instruction(&Instruction::LocalGet(src_ptr_local));
            for i in 1..result_count {
                f.instruction(&Instruction::LocalGet(first_result_local_idx + i));
            }
        } else {
            // Passthrough return: push every stashed slot in order.
            for i in 0..result_count {
                f.instruction(&Instruction::LocalGet(first_result_local_idx + i));
            }
        }
    } else if post_return_idx.is_none() && ret_copy_plan.is_none() {
        // Bare passthrough with no result locals — the target's
        // returns are already at the top of the stack.
    }
    f.instruction(&Instruction::End);
    let mut codes = CodeSection::new();
    codes.function(&f);
    Ok(codes)
}

/// Emit the per-element `list<string>` (utf-8) marshal loop.
///
/// Preconditions on the stack: none — every operand is read from a
/// local. Preconditions on locals:
/// - `src_hdr_ptr_local` — the source-side header buffer pointer
///   (first flat slot of the ListString param).
/// - `count_local` — element count (second flat slot).
/// - `tgt_hdr_ptr_local` — the target-side header buffer pointer
///   (result of the outer `tgt_realloc(0, 0, 4, count * 8)` call).
/// - [`ListStringSlots`] — pre-allocated scratch (counter, row
///   offset, sub-payload src / len / tgt).
///
/// Postcondition: the target header buffer at `tgt_hdr_ptr_local`
/// contains `count` rows of `[i32 sub_tgt_ptr, i32 sub_len]` where
/// each sub-payload has been `tgt_realloc`'d + `memory.copy`'d from
/// `src_mem` to `tgt_mem`.
#[allow(clippy::too_many_arguments)]
fn emit_list_string_loop(
    f: &mut Function,
    src_hdr_ptr_local: u32,
    count_local: u32,
    tgt_hdr_ptr_local: u32,
    tgt_realloc_idx: u32,
    src_mem_space_idx: u32,
    tgt_mem_space_idx: u32,
    slots: ListStringSlots,
) {
    // i = 0
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(slots.i));

    // block $exit { loop $body { ...; br $body } }
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));

    // if i >= count: br $exit  (label depth 1 — out through the block)
    f.instruction(&Instruction::LocalGet(slots.i));
    f.instruction(&Instruction::LocalGet(count_local));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    // row_off = i * 8
    f.instruction(&Instruction::LocalGet(slots.i));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalSet(slots.row_off));

    // sub_src = i32.load [src_hdr_ptr + row_off] from src_mem
    f.instruction(&Instruction::LocalGet(src_hdr_ptr_local));
    f.instruction(&Instruction::LocalGet(slots.row_off));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(MemArg {
        offset: 0,
        align: 2,
        memory_index: src_mem_space_idx,
    }));
    f.instruction(&Instruction::LocalSet(slots.sub_src));

    // sub_len = i32.load [src_hdr_ptr + row_off + 4] from src_mem
    f.instruction(&Instruction::LocalGet(src_hdr_ptr_local));
    f.instruction(&Instruction::LocalGet(slots.row_off));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(MemArg {
        offset: 4,
        align: 2,
        memory_index: src_mem_space_idx,
    }));
    f.instruction(&Instruction::LocalSet(slots.sub_len));

    // sub_tgt = tgt_realloc(0, 0, 1, sub_len)   (utf-8 payload align = 1)
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalGet(slots.sub_len));
    f.instruction(&Instruction::Call(tgt_realloc_idx));
    f.instruction(&Instruction::LocalSet(slots.sub_tgt));

    // memory.copy dst=tgt_mem[sub_tgt] src=src_mem[sub_src] count=sub_len
    f.instruction(&Instruction::LocalGet(slots.sub_tgt));
    f.instruction(&Instruction::LocalGet(slots.sub_src));
    f.instruction(&Instruction::LocalGet(slots.sub_len));
    f.instruction(&Instruction::MemoryCopy {
        src_mem: src_mem_space_idx,
        dst_mem: tgt_mem_space_idx,
    });

    // i32.store [tgt_hdr_ptr + row_off + 0] = sub_tgt   (in tgt_mem)
    f.instruction(&Instruction::LocalGet(tgt_hdr_ptr_local));
    f.instruction(&Instruction::LocalGet(slots.row_off));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(slots.sub_tgt));
    f.instruction(&Instruction::I32Store(MemArg {
        offset: 0,
        align: 2,
        memory_index: tgt_mem_space_idx,
    }));

    // i32.store [tgt_hdr_ptr + row_off + 4] = sub_len   (in tgt_mem)
    f.instruction(&Instruction::LocalGet(tgt_hdr_ptr_local));
    f.instruction(&Instruction::LocalGet(slots.row_off));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(slots.sub_len));
    f.instruction(&Instruction::I32Store(MemArg {
        offset: 4,
        align: 2,
        memory_index: tgt_mem_space_idx,
    }));

    // i += 1
    f.instruction(&Instruction::LocalGet(slots.i));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(slots.i));

    // continue loop
    f.instruction(&Instruction::Br(0));

    // end loop
    f.instruction(&Instruction::End);
    // end block
    f.instruction(&Instruction::End);
}

/// Flat form of the input func type — flat params and flat results.
struct FlatShape {
    params: Vec<WasmValType>,
    results: Vec<WasmValType>,
}

fn flatten_shape(
    func_ty: &FuncType,
    resolver: &dyn TypeResolver,
) -> Result<FlatShape, GenError> {
    let mut flat_params_core: Vec<CoreFlatType> = Vec::new();
    for (_, ty) in &func_ty.params {
        let flat = flatten_val_type(ty, resolver)?;
        flat_params_core.extend(flat);
    }
    let flat_results_core: Vec<CoreFlatType> = match &func_ty.result {
        None => Vec::new(),
        Some(ty) => flatten_val_type(ty, resolver)?,
    };
    Ok(FlatShape {
        params: flat_params_core
            .iter()
            .copied()
            .map(to_wasm_valtype)
            .collect(),
        results: flat_results_core
            .iter()
            .copied()
            .map(to_wasm_valtype)
            .collect(),
    })
}

/// Recursively flatten a [`ValType`] through the caller-supplied
/// resolver, returning either the flat core-type sequence or a typed
/// error (memory-mode required, deferred family, unresolved ref).
fn flatten_val_type(
    ty: &ValType,
    resolver: &dyn TypeResolver,
) -> Result<Vec<CoreFlatType>, GenError> {
    match ty {
        ValType::Prim(p) => flatten_prim(*p),
        ValType::Ref(idx) => {
            let def = resolver
                .resolve(*idx)
                .ok_or(GenError::UnresolvedTypeRef { index: idx.0 })?;
            flatten_def_val_type(def, resolver)
        }
    }
}

/// Flatten a scalar / string / error-context primitive.
///
/// `string` flattens to `[i32, i32]` — the (ptr, tagged-code-units)
/// header. In canon-lift trampoline mode (this crate today) the
/// header flows straight through to the core target, which reads its
/// own linear memory using the ptr it receives; no memory-mode
/// marshalling by the adapter itself is required. Fused
/// lift-then-lower — where the adapter would have to *copy* the
/// payload from a source component's memory into a target
/// component's memory via `realloc` — lands in the R2 round; see the
/// module docstring.
///
/// `error-context` stays deferred because it is a whole value family
/// (handle table + host callbacks), not just a marshalling shape.
fn flatten_prim(p: PrimValType) -> Result<Vec<CoreFlatType>, GenError> {
    match p {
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
        | PrimValType::String => Ok(flatten(&p)),
        PrimValType::ErrorContext => Err(GenError::UnsupportedAggregate {
            reason: "error-context is a deferred value family",
        }),
    }
}

/// Flatten a `defvaltype` — the recursive workhorse.
fn flatten_def_val_type(
    def: &DefValType,
    resolver: &dyn TypeResolver,
) -> Result<Vec<CoreFlatType>, GenError> {
    match def {
        DefValType::Prim(p) => flatten_prim(*p),
        DefValType::Record(fields) => {
            // Compute each field's flat sequence, then concatenate.
            // Ownership of the temporary Vecs is kept until the fold
            // is done so `flatten_record` can borrow each slice.
            let per_field: Vec<Vec<CoreFlatType>> = fields
                .iter()
                .map(|f| flatten_val_type(&f.ty, resolver))
                .collect::<Result<_, _>>()?;
            Ok(flatten_record(per_field.iter().map(Vec::as_slice)))
        }
        DefValType::Tuple(elements) => {
            let per_element: Vec<Vec<CoreFlatType>> = elements
                .iter()
                .map(|t| flatten_val_type(t, resolver))
                .collect::<Result<_, _>>()?;
            Ok(flatten_tuple(per_element.iter().map(Vec::as_slice)))
        }
        DefValType::List(_) => {
            // `list<T>` flat form is always `[i32, i32]` — the (ptr,
            // count) header of the out-of-line element buffer. The
            // element type does not appear on the flat wire (per
            // `flatten_list()` in wasmcm-canonical). In canon-lift
            // trampoline mode, this header passes straight through to
            // the core target, which reads element data from its own
            // linear memory. Fused lift-then-lower — where the
            // adapter would copy the element buffer between two
            // component memories — is deferred to the R2 round.
            //
            // TODO(M10): when fused-mode emission lands, dispatch on
            // an adapter-mode flag to either preserve this flat
            // passthrough or emit a `realloc` + element-loop copy.
            Ok(flatten_list())
        }
        DefValType::Flags(labels) => {
            let n = u32::try_from(labels.len()).map_err(|_| GenError::UnsupportedFeature {
                reason: "flags label count exceeds u32",
            })?;
            Ok(flatten_flags(n))
        }
        DefValType::Enum(_cases) => {
            // Per §Flattening an enum's flat form is always `[i32]`
            // regardless of case count — the discriminant is
            // sign-extended into a full i32 on the flat wire even
            // when its in-memory representation is one or two bytes.
            Ok(flatten_enum(0))
        }
        // M10 R3.1: the flat-passthrough body handles variant /
        // option / result correctly at the wire level — both sides
        // of the adapter agree on the *joined* form (see
        // `wasmcm_canonical::layout::flatten_variant` /
        // `join_types`), so the passthrough is bit-optimal and the
        // adapter itself needs no per-case dispatch or reinterpret
        // ops. The join-slot coercion (`f32.reinterpret_i32` /
        // masks) happens inside
        // `wasmcm_canonical::coerce_lift` / `coerce_lower`, and R3.1
        // wires those into the runtime's marshal plan
        // (`wasmcm-runtime/src/plan.rs`, `PlanOp::Variant`) so the
        // covered arms short-circuit past the interpreter walker on
        // both the lower and lift paths. See ADR-007 §Deferred: the
        // adapter-side emission variant of R3.1 (per-case unpacking
        // to case-specific flat targets) is only meaningful for the
        // R4 fused-mode surface where the source and target
        // components use *different* joined forms; that variant
        // stays deferred with R4.
        DefValType::Variant(cases) => flatten_variant_cases(
            cases.iter().map(|c| c.ty.as_ref()),
            resolver,
        ),
        DefValType::Option(inner) => {
            // Despecializes to variant { none, some(T) }.
            let some_flat = flatten_val_type(inner, resolver)?;
            let per_case: [Option<&[CoreFlatType]>; 2] = [None, Some(&some_flat)];
            Ok(flatten_variant(&per_case))
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                Some(t) => Some(flatten_val_type(t, resolver)?),
                None => None,
            };
            let err_flat = match err {
                Some(t) => Some(flatten_val_type(t, resolver)?),
                None => None,
            };
            let per_case: [Option<&[CoreFlatType]>; 2] = [
                ok_flat.as_deref(),
                err_flat.as_deref(),
            ];
            Ok(flatten_variant(&per_case))
        }
        // Resource handles are a single i32 slot — same as any other
        // handle-shaped scalar. `own` / `borrow` differ only in
        // ownership semantics, which the ABI enforces one layer up.
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(vec![CoreFlatType::I32]),
        DefValType::Stream(_)
        | DefValType::Future(_)
        | DefValType::Map { .. }
        | DefValType::FixedLengthList { .. }
        | DefValType::ErrorContext => Err(GenError::UnsupportedAggregate {
            reason: "stream / future / map / fixed-length-list / error-context are deferred",
        }),
    }
}

/// Flatten a variant given its cases' payload val-types. Payload
/// resolution recurses through `resolver`. The intermediate storage
/// keeps each case's flat vec alive until `flatten_variant` has
/// consumed the slice.
fn flatten_variant_cases<'a, I>(
    cases: I,
    resolver: &dyn TypeResolver,
) -> Result<Vec<CoreFlatType>, GenError>
where
    I: IntoIterator<Item = Option<&'a ValType>>,
{
    // Materialise each case's payload flat vec upfront so we can hand
    // out borrows to `flatten_variant`.
    let per_case_owned: Vec<Option<Vec<CoreFlatType>>> = cases
        .into_iter()
        .map(|opt| match opt {
            None => Ok(None),
            Some(ty) => Ok(Some(flatten_val_type(ty, resolver)?)),
        })
        .collect::<Result<_, GenError>>()?;
    let borrows: Vec<Option<&[CoreFlatType]>> =
        per_case_owned.iter().map(|o| o.as_deref()).collect();
    Ok(flatten_variant(&borrows))
}

/// The four type-section indices the generator hands out.
///
/// Type 0 (adapter) and Type 1 (target) carry the same flat signature
/// — the R1 flat-passthrough body passes params straight through to
/// the target, so lifting and lowering both amount to a bit-identical
/// reinterpretation. Type 2 (only when `post_return_idx` is `Some`)
/// is the post-return signature: params = the flat result slots,
/// results = none. The final entry is a filler `() -> ()` type used
/// to type any imported func whose index falls in `0..=max_func_idx`
/// but is neither the target nor the post-return.
struct TypeIndices {
    adapter: u32,
    target: u32,
    post_return: Option<u32>,
    filler: u32,
}

fn build_type_section(
    flat_params: &[WasmValType],
    flat_results: &[WasmValType],
    has_post_return: bool,
) -> (TypeSection, TypeIndices) {
    let mut types = TypeSection::new();
    types
        .ty()
        .function(flat_params.iter().copied(), flat_results.iter().copied());
    types
        .ty()
        .function(flat_params.iter().copied(), flat_results.iter().copied());

    let (post_return, filler) = if has_post_return {
        types.ty().function(
            flat_results.iter().copied(),
            core::iter::empty::<WasmValType>(),
        );
        (Some(2u32), 3u32)
    } else {
        (None, 2u32)
    };
    types.ty().function(
        core::iter::empty::<WasmValType>(),
        core::iter::empty::<WasmValType>(),
    );
    (
        types,
        TypeIndices {
            adapter: 0,
            target: 1,
            post_return,
            filler,
        },
    )
}

fn build_import_section(
    indices: &TypeIndices,
    core_target_idx: u32,
    post_return_idx: Option<u32>,
) -> ImportSection {
    let mut imports = ImportSection::new();
    let max_func_idx = core::cmp::max(core_target_idx, post_return_idx.unwrap_or(0));
    for i in 0..=max_func_idx {
        let ty_idx = if i == core_target_idx {
            indices.target
        } else if Some(i) == post_return_idx {
            indices.post_return.unwrap_or(indices.filler)
        } else {
            indices.filler
        };
        let name = format!("f{i}");
        imports.import("wasmcm:adapter-poc", &name, EntityType::Function(ty_idx));
    }
    imports
}

fn build_code_section(
    flat_params: &[WasmValType],
    flat_results: &[WasmValType],
    core_target_idx: u32,
    post_return_idx: Option<u32>,
) -> Result<CodeSection, GenError> {
    // Flat-passthrough body: for each flat param slot, push it onto
    // the stack, then call the target. When a post-return is declared
    // we stash the flat results in per-slot scratch locals (multi-value
    // returns come off the stack in reverse), invoke post-return with
    // them, then re-push each in declaration order for the adapter's
    // own return.
    let param_count =
        u32::try_from(flat_params.len()).map_err(|_| GenError::UnsupportedFeature {
            reason: "too many flat params",
        })?;

    // Allocate one scratch local per return slot when post-return is
    // declared and the func has a non-empty flat return sequence.
    // Locals are packed one-per-type into `Function::new`'s (count, ty)
    // grouping so we get a small code-section footprint.
    let need_result_locals = post_return_idx.is_some() && !flat_results.is_empty();
    let mut locals: Vec<(u32, WasmValType)> = Vec::new();
    if need_result_locals {
        // Group consecutive results of the same type into a single
        // (count, ty) run — matches wasm-encoder's local-encoding
        // convention.
        let mut run_ty: Option<WasmValType> = None;
        let mut run_count: u32 = 0;
        for &ty in flat_results {
            match run_ty {
                Some(t) if t == ty => run_count += 1,
                _ => {
                    if let Some(t) = run_ty {
                        locals.push((run_count, t));
                    }
                    run_ty = Some(ty);
                    run_count = 1;
                }
            }
        }
        if let (Some(t), c) = (run_ty, run_count) {
            if c > 0 {
                locals.push((c, t));
            }
        }
    }
    let first_result_local_idx = param_count;

    let mut f = Function::new(locals);
    for i in 0..param_count {
        f.instruction(&Instruction::LocalGet(i));
    }
    f.instruction(&Instruction::Call(core_target_idx));
    if let Some(pr_idx) = post_return_idx {
        if need_result_locals {
            // Multi-value results come off the stack top-first — the
            // last declared result sits on top. LocalSet in reverse
            // order stashes them into locals in declaration order.
            let result_count =
                u32::try_from(flat_results.len()).map_err(|_| {
                    GenError::UnsupportedFeature {
                        reason: "too many flat results",
                    }
                })?;
            for i in (0..result_count).rev() {
                f.instruction(&Instruction::LocalSet(first_result_local_idx + i));
            }
            // Push all results in declaration order for post-return.
            for i in 0..result_count {
                f.instruction(&Instruction::LocalGet(first_result_local_idx + i));
            }
            f.instruction(&Instruction::Call(pr_idx));
            // Push all results again for the adapter's own return.
            for i in 0..result_count {
                f.instruction(&Instruction::LocalGet(first_result_local_idx + i));
            }
        } else {
            // No returns to preserve — invoke post-return directly.
            f.instruction(&Instruction::Call(pr_idx));
        }
    }
    f.instruction(&Instruction::End);
    let mut codes = CodeSection::new();
    codes.function(&f);
    Ok(codes)
}

/// Bridge the canonical-ABI four-arm flat type vocabulary onto
/// wasm-encoder's [`WasmValType`]. Deliberately restricted to the
/// same four arms — the flat wire never carries reference or
/// vector types.
fn to_wasm_valtype(c: CoreFlatType) -> WasmValType {
    match c {
        CoreFlatType::I32 => WasmValType::I32,
        CoreFlatType::I64 => WasmValType::I64,
        CoreFlatType::F32 => WasmValType::F32,
        CoreFlatType::F64 => WasmValType::F64,
    }
}
