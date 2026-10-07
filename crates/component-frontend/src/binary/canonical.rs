//! `Payload::ComponentCanonicalSection` → canonical functions appended
//! to the owning component's function index space. Lift operations
//! produce a `Function` with captured [`CanonicalOptions`]; lowers,
//! resource ops, and other intrinsics track a FuncId placeholder so
//! later index-based references resolve.

use component_ir::{
    component::{CanonicalOptions, StringEncoding},
    interface::Function,
    metadata::Origin,
    program::Program,
    TargetFeatures,
};
use wasmparser::{CanonicalFunction, ComponentCanonicalSectionReader, CanonicalOption};

use super::context::DecodeContext;
use super::DecodeError;

pub(super) fn handle_canonical_section(
    program: &mut Program,
    cx: &mut DecodeContext,
    rdr: ComponentCanonicalSectionReader<'_>,
) -> Result<(), DecodeError> {
    for item in rdr.into_iter_with_offsets() {
        let (offset, cf) = item?;
        let origin = Origin::from_source(cx.source, offset as u64..offset as u64);
        match cf {
            CanonicalFunction::Lift {
                core_func_index: _,
                type_index,
                options,
            } => {
                let fid = material_function(program, cx, type_index, &options, &origin, false);
                cx.funcs.push(fid);
            }
            CanonicalFunction::Lower {
                func_index: _,
                options,
            } => {
                let fid = material_function(program, cx, u32::MAX, &options, &origin, true);
                cx.funcs.push(fid);
            }
            CanonicalFunction::ResourceNew { resource: _ }
            | CanonicalFunction::ResourceDrop { resource: _ }
            | CanonicalFunction::ResourceRep { resource: _ } => {
                program.components[cx.owner]
                    .features
                    .set(TargetFeatures::RESOURCES);
                let fid = material_function(program, cx, u32::MAX, &[], &origin, true);
                cx.funcs.push(fid);
            }
            _ => {
                // Phase 1: catch-all for async intrinsics (BackpressureSet,
                // TaskReturn, Yield, StreamNew, FutureNew, ErrorContextNew,
                // etc.). Record a placeholder function so index-space
                // alignment is preserved.
                program.components[cx.owner]
                    .features
                    .set(TargetFeatures::ASYNC);
                let fid = material_function(program, cx, u32::MAX, &[], &origin, true);
                cx.funcs.push(fid);
            }
        }
    }
    Ok(())
}

fn material_function(
    program: &mut Program,
    cx: &mut DecodeContext,
    type_index: u32,
    options: &[CanonicalOption],
    origin: &Origin,
    opaque_body: bool,
) -> component_ir::FuncId {
    let canonical = Some(translate_canonical_options(cx, options));
    // If we have a known component func type for this lift, we clone its
    // params/results — otherwise we emit an empty signature. Phase 1
    // doesn't need signature fidelity for lowers / intrinsics.
    let (params, results, is_async) = if opaque_body || type_index == u32::MAX {
        (Vec::new(), Vec::new(), has_async(options))
    } else {
        match cx.component_types.get(type_index as usize) {
            Some(super::context::TypeEntry::Func(id)) => {
                let f = &program.functions[*id];
                (f.params.clone(), f.results.clone(), has_async(options))
            }
            _ => (Vec::new(), Vec::new(), has_async(options)),
        }
    };
    if is_async {
        program.components[cx.owner]
            .features
            .set(TargetFeatures::ASYNC);
    }
    for o in options {
        if matches!(o, CanonicalOption::UTF16 | CanonicalOption::CompactUTF16) {
            program.components[cx.owner]
                .features
                .set(TargetFeatures::UTF16);
        }
        if matches!(o, CanonicalOption::PostReturn(_)) {
            program.components[cx.owner]
                .features
                .set(TargetFeatures::POST_RETURN);
        }
        if matches!(o, CanonicalOption::Callback(_)) {
            program.components[cx.owner]
                .features
                .set(TargetFeatures::CALLBACK);
        }
        if matches!(o, CanonicalOption::Gc) {
            program.components[cx.owner].features.set(TargetFeatures::GC);
        }
    }
    program.functions.alloc(Function {
        name: String::new(),
        params,
        results,
        is_async,
        canonical_abi: canonical,
        origin: origin.clone(),
    })
}

fn has_async(options: &[CanonicalOption]) -> bool {
    options.iter().any(|o| matches!(o, CanonicalOption::Async))
}

fn translate_canonical_options(
    _cx: &DecodeContext,
    options: &[CanonicalOption],
) -> CanonicalOptions {
    let mut out = CanonicalOptions::default();
    for o in options {
        match o {
            CanonicalOption::UTF8 => out.string_encoding = StringEncoding::Utf8,
            CanonicalOption::UTF16 => out.string_encoding = StringEncoding::Utf16,
            CanonicalOption::CompactUTF16 => out.string_encoding = StringEncoding::CompactUtf16,
            CanonicalOption::Memory(idx) => out.memory_core_index = Some(*idx),
            CanonicalOption::Realloc(idx) => out.realloc_core_index = Some(*idx),
            CanonicalOption::PostReturn(idx) => out.post_return_core_index = Some(*idx),
            CanonicalOption::Async => out.is_async = true,
            CanonicalOption::Callback(idx) => out.callback_core_index = Some(*idx),
            CanonicalOption::CoreType(idx) => out.core_type_index = Some(*idx),
            CanonicalOption::Gc => out.gc = true,
        }
    }
    out
}
