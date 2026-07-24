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
//! - Fused lift-then-lower emission — copying `string` / `list<T>`
//!   payloads from a source component's linear memory into a target
//!   component's memory via `realloc` + element-loop stores. This is
//!   the "adapter is emitting canonical-ABI `load_*` / `store_*` op
//!   sequences" story and lands in the R2 round; canon-lift trampoline
//!   mode (this crate today) never needs it.
//! - `error-context`, `stream<T>`, `future<T>`, `map<K, V>`,
//!   fixed-length lists — deferred value families.
//!
//! Every path outside the covered surface returns [`GenError`] up
//! front. When memory-mode support arrives the generator grows new
//! code paths behind the same [`generate_lift_adapter`] entry point;
//! the signature and the byte-output contract stay the same.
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
    CodeSection, EntityType, ExportKind, ExportSection, Function, FunctionSection,
    ImportSection, Instruction, Module, TypeSection, ValType as WasmValType,
};
use wasmcm_canonical::{
    flatten, flatten_enum, flatten_flags, flatten_list, flatten_record, flatten_tuple,
    flatten_variant, CoreFlatType, StringEncoding,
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
        // TODO(M10 R3.1): Emit join-slot coercion for variants whose
        // cases carry payloads of mixed core types (e.g. `variant<f32
        // | s32>` — the join slot is i64, and the interpreter walks
        // `f32.reinterpret_i32` / masks per case). The R3 flat-
        // passthrough body is correct for variants whose payloads
        // already share a flat form, but for mixed-payload variants
        // the emitted body needs to reinterpret per case. The runtime-
        // side R3 plan refuses variant/option/result at build so
        // these shapes still ride the interpreter path today; R3.1
        // adds an adapter-side emission path so the plan can accept
        // them and short-circuit past the interpreter.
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
