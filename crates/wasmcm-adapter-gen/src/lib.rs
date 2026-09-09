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
//! [`wasmcm_ir::ValType::Ref`] references into the enclosing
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

use alloc::vec::Vec;

use wasm_encoder::{ExportKind, ExportSection, FunctionSection, Module};
use wasmcm_canonical::StringEncoding;
use wasmcm_ir::FuncType;

mod emit_basic;
mod emit_fused;
mod error;
mod flatten;
mod fused_plan;
mod resolver;

pub use error::{Direction, GenError};
pub use resolver::{NoTypeRefs, TypeResolver};

use emit_basic::{build_code_section, build_import_section, build_type_section};
use emit_fused::{build_code_section_fused, build_import_section_fused, build_type_section_fused};
use flatten::{flatten_shape, FlatShape};
use fused_plan::{classify_fused_param, CopyPlan, FusedParamPlan};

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
        return Err(GenError::UnsupportedFeature {
            reason: "async lift",
        });
    }
    if opts.src_memory_idx == opts.tgt_memory_idx {
        return Err(GenError::UnsupportedFeature {
            reason: "fused emission requires distinct src/tgt memory imports; \
                     use generate_lift_adapter for same-memory shapes",
        });
    }
    if opts.post_return_idx == Some(opts.core_target_idx) {
        return Err(GenError::TargetAndPostReturnCollide {
            idx: opts.core_target_idx,
        });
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
                CopyPlan::Bytes
                | CopyPlan::Utf16
                | CopyPlan::Latin1Utf16
                | CopyPlan::List { .. } => {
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
        .ok_or(GenError::UnsupportedFeature {
            reason: "func index space overflow",
        })?;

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
        /* src memory space idx */
        0,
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
