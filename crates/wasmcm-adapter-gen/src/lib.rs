//! Generated adapter modules for the Canonical ABI (Milestone 10 POC).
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
//! This crate is the smallest possible slice of that story. It
//! generates the byte-shape for exactly one canon-lift signature at a
//! time and proves the shape validates. It does **not** compile or run
//! the module — that is follow-up integration work (§13 milestone
//! close-out plus per-adapter engine wiring).
//!
//! # POC scope
//!
//! - Scalar params only (twelve numeric arms + `char`).
//! - Zero or one scalar result — a single flat slot.
//! - No aggregates (`string`, `list<T>`, records, tuples, variants,
//!   options, results, flags, enums).
//! - No resources.
//! - No async / callback opts.
//!
//! Every path outside that scope returns [`GenError`] up front. When
//! aggregate support arrives the generator grows new code paths behind
//! the same [`generate_lift_adapter`] entry point; the signature and
//! the byte-output contract stay the same.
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
use alloc::vec::Vec;

use wasm_encoder::{
    CodeSection, EntityType, ExportKind, ExportSection, Function, FunctionSection,
    ImportSection, Instruction, Module, TypeSection, ValType as WasmValType,
};
use wasmcm_canonical::{flatten, CoreFlatType, StringEncoding};
use wasmcm_ir::{FuncType, PrimValType, ValType};

/// Failure modes surfaced by [`generate_lift_adapter`].
///
/// The POC deliberately returns typed errors rather than panicking on
/// every out-of-scope input — callers exercising the pre-release
/// adapter path can then fall back to the interpreter without a
/// crash.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum GenError {
    /// The function type carries a `string`, `list<T>`, record,
    /// tuple, variant, option, result, flags, enum, or a
    /// `TypeIdx`-typed reference — none of which the scalar-only POC
    /// marshals in-line.
    #[error("aggregate value types are not supported in the M10 POC")]
    UnsupportedAggregate,

    /// The function type would flatten to more than one flat result
    /// slot. The scalar POC only handles the one-flat-slot return
    /// convention; multi-slot / memory-return convention wiring
    /// arrives with aggregate support.
    #[error("multi-slot return convention not supported in the M10 POC")]
    UnsupportedReturnConvention,

    /// The function type declares a feature (async, resources, value
    /// bindings) that the POC rejects up front.
    #[error("feature not supported in the M10 POC: {reason}")]
    UnsupportedFeature {
        /// Short one-line reason string suitable for log output.
        reason: &'static str,
    },
}

/// Generate a core-Wasm adapter module for a scalar `canon lift`.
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
///   Scalar params + zero-or-one scalar result only in the POC.
/// - `memory_idx` — `(memory M)` opt from the surrounding `canon lift`.
///   Accepted but unused for the scalar body (memory is only touched
///   by aggregate marshaling); kept in the signature so the API is
///   stable across the POC → M10-complete transition.
/// - `realloc_idx` — `(realloc R)` opt. Same acceptance-but-unused
///   note as `memory_idx`.
/// - `post_return_idx` — `(post-return P)` opt. When `Some`, the
///   adapter invokes the function at that index with the flat result
///   values before returning them.
/// - `core_target_idx` — index into the resulting module's func index
///   space of the underlying core function.
/// - `string_encoding` — accepted but unused for the scalar POC.
///
/// # Errors
///
/// Returns [`GenError::UnsupportedAggregate`] if any param or the
/// result is not a scalar primitive; [`GenError::UnsupportedFeature`]
/// if `func_ty.is_async` is set or the func index space overflows;
/// [`GenError::UnsupportedReturnConvention`] if the return would use
/// more than one flat slot (unreachable for scalar-only in practice,
/// checked defensively for future growth).
pub fn generate_lift_adapter(
    func_ty: &FuncType,
    memory_idx: u32,
    realloc_idx: u32,
    post_return_idx: Option<u32>,
    core_target_idx: u32,
    string_encoding: StringEncoding,
) -> Result<Vec<u8>, GenError> {
    // Accept these opts so the signature is future-proof, then explicitly
    // discard them — the scalar body has no use for either the memory
    // or the realloc slot, and the encoding does not affect a scalar
    // wire (only `string` / `list<char>` care).
    let _ = (memory_idx, realloc_idx, string_encoding);

    if func_ty.is_async {
        return Err(GenError::UnsupportedFeature {
            reason: "async lift",
        });
    }

    let FlatShape {
        params: flat_params_wasm,
        results: flat_results_wasm,
    } = flatten_scalar_shape(func_ty)?;

    let (types, indices) =
        build_type_section(&flat_params_wasm, &flat_results_wasm, post_return_idx.is_some());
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

/// Flat form of a scalar POC func type — flat params and (0 or 1)
/// flat result slots. Any aggregate / typed-reference param or result
/// is rejected up front by [`as_scalar_prim`].
struct FlatShape {
    params: Vec<WasmValType>,
    results: Vec<WasmValType>,
}

fn flatten_scalar_shape(func_ty: &FuncType) -> Result<FlatShape, GenError> {
    // Flatten each param + the (optional) result through the
    // canonical-ABI vocabulary. `flatten` rejects nothing on its own —
    // aggregate arms of `PrimValType` (`String`, `ErrorContext`) are
    // filtered out in `as_scalar_prim` above the call.
    let mut flat_params_core: Vec<CoreFlatType> = Vec::new();
    for (_, ty) in &func_ty.params {
        let prim = as_scalar_prim(ty)?;
        flat_params_core.extend(flatten(&prim));
    }
    let flat_results_core: Vec<CoreFlatType> = match &func_ty.result {
        None => Vec::new(),
        Some(ty) => flatten(&as_scalar_prim(ty)?),
    };
    if flat_results_core.len() > 1 {
        return Err(GenError::UnsupportedReturnConvention);
    }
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

/// The four type-section indices the generator hands out.
///
/// Type 0 (adapter) and Type 1 (target) carry the same flat signature
/// — the POC scalar body passes params straight through to the
/// target, so lifting and lowering both amount to a bit-identical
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
    // For each flat param slot, push it onto the stack, then call the
    // target. If a post-return is declared we stash the flat result
    // in a scratch local, invoke post-return with it, and re-push it
    // for the adapter's own return.
    let param_count = u32::try_from(flat_params.len()).map_err(|_| {
        GenError::UnsupportedFeature {
            reason: "too many flat params",
        }
    })?;

    // Only allocate a scratch local when we need one — the local
    // index space starts immediately after the last param.
    let (locals, result_local_idx) = if post_return_idx.is_some() && !flat_results.is_empty() {
        let local_ty = flat_results[0];
        (alloc::vec![(1u32, local_ty)], Some(param_count))
    } else {
        (Vec::new(), None)
    };

    let mut f = Function::new(locals);
    for i in 0..param_count {
        f.instruction(&Instruction::LocalGet(i));
    }
    f.instruction(&Instruction::Call(core_target_idx));
    if let Some(pr_idx) = post_return_idx {
        if let Some(local_idx) = result_local_idx {
            f.instruction(&Instruction::LocalSet(local_idx));
            f.instruction(&Instruction::LocalGet(local_idx));
            f.instruction(&Instruction::Call(pr_idx));
            f.instruction(&Instruction::LocalGet(local_idx));
        } else {
            f.instruction(&Instruction::Call(pr_idx));
        }
    }
    f.instruction(&Instruction::End);
    let mut codes = CodeSection::new();
    codes.function(&f);
    Ok(codes)
}

/// Narrow a [`ValType`] to a scalar [`PrimValType`], rejecting
/// aggregates and typed references.
fn as_scalar_prim(ty: &ValType) -> Result<PrimValType, GenError> {
    match ty {
        ValType::Prim(
            p @ (PrimValType::Bool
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
            | PrimValType::Char),
        ) => Ok(*p),
        ValType::Prim(PrimValType::String | PrimValType::ErrorContext) | ValType::Ref(_) => {
            Err(GenError::UnsupportedAggregate)
        }
    }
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
