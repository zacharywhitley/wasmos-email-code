//! Emit the type / import / code sections for the R1 flat-passthrough
//! (non-fused) canon-lift + canon-lower body.
//!
//! Extracted from `lib.rs` as part of the M10 R4 file-split refactor
//! — no behavioural change. The `TypeIndices` struct is exposed at
//! `pub(crate)` because the fused emitter's `build_type_section_fused`
//! layers a realloc-signature append on top of this crate's base
//! type-section builder.

use alloc::format;
use alloc::vec::Vec;

use wasm_encoder::{
    CodeSection, EntityType, Function, ImportSection, Instruction, TypeSection,
    ValType as WasmValType,
};

use crate::error::GenError;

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
pub(crate) struct TypeIndices {
    pub(crate) adapter: u32,
    pub(crate) target: u32,
    pub(crate) post_return: Option<u32>,
    pub(crate) filler: u32,
}

pub(crate) fn build_type_section(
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

pub(crate) fn build_import_section(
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

pub(crate) fn build_code_section(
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
