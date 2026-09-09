//! Type / import / code section emitters for the fused canon-lift
//! body.
//!
//! Extracted from `lib.rs` as part of the M10 R4 file-split refactor
//! — no behavioural change. The three `build_*_fused` helpers are
//! `pub(crate)` because `generate_fused_lift_adapter_impl` drives
//! them from `lib.rs`; everything else is a private helper of
//! [`build_code_section_fused`].

use alloc::format;
use alloc::vec::Vec;

use wasm_encoder::{
    BlockType, CodeSection, EntityType, Function, ImportSection, Instruction, MemArg, MemoryType,
    TypeSection, ValType as WasmValType,
};

use crate::emit_basic::{build_type_section, TypeIndices};
use crate::error::GenError;
use crate::fused_plan::{CopyPlan, FusedParamPlan};

/// Type-section builder for fused emission. Appends a
/// `(i32,i32,i32,i32) -> i32` realloc type to the base set built by
/// [`build_type_section`] so the realloc import can be typed
/// correctly (a distinct signature from the target / post-return
/// / filler slots).
pub(crate) fn build_type_section_fused(
    flat_params: &[WasmValType],
    flat_results: &[WasmValType],
    has_post_return: bool,
) -> (TypeSection, TypeIndices, u32) {
    let (mut types, indices) = build_type_section(flat_params, flat_results, has_post_return);
    // Realloc goes last so the base indices stay stable.
    let realloc_ty_idx = if has_post_return { 4u32 } else { 3u32 };
    types.ty().function(
        [
            WasmValType::I32,
            WasmValType::I32,
            WasmValType::I32,
            WasmValType::I32,
        ],
        [WasmValType::I32],
    );
    (types, indices, realloc_ty_idx)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_import_section_fused(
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
            let bl_idx = tmp_byte_len_idx.expect("tmp_byte_len allocated for ListString plan");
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
pub(crate) fn build_code_section_fused(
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
    let (mut needs_byte_len, mut needs_align) =
        param_plans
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
    let need_result_locals =
        !flat_results.is_empty() && (post_return_idx.is_some() || ret_copy_plan.is_some());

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
    let result_count =
        u32::try_from(flat_results.len()).map_err(|_| GenError::UnsupportedFeature {
            reason: "too many flat results",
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
        let src_r = src_realloc_idx.expect("src_realloc_idx present whenever return plan is Copy");
        let ret_tgt_ptr_local = first_result_local_idx;
        let ret_second_slot_local = first_result_local_idx + 1;
        let src_ptr_local =
            ret_src_ptr_local.expect("ret_src_ptr_local allocated for bulk-copy return");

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
            let src_ptr_local =
                ret_src_ptr_local.expect("ret_src_ptr_local allocated for bulk-copy return");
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
