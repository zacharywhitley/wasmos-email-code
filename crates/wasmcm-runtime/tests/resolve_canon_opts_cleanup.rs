//! `resolve_canon_opts` cleanup — memory-mode results without
//! `(realloc)` on a canon-lift must resolve cleanly.
//!
//! The pre-cleanup rule refused any memory-mode signature that lacked
//! both `(memory)` AND `(realloc)`. That refusal was too strict: on a
//! canon-lift, `realloc` is only needed when the HOST has to allocate
//! space in guest memory for a param. Memory-mode RESULTS (e.g. a
//! `string` or `list<T>` return) are allocated by the GUEST — the
//! host reads via `(memory)` and the guest reclaims via
//! `(post-return)`. wit-bindgen emits exactly this shape for read-
//! only lifts, e.g. `() -> string` with
//! `(memory M) string-encoding=utf8 (post-return N)` and NO realloc.
//!
//! Task #96's Wall 11 pre-resolution path had to bypass
//! `resolve_canon_opts` entirely to admit that shape; this file pins
//! the cleaned-up behaviour where the helper itself accepts the shape
//! and the Wall 11 path calls it normally.
//!
//! # What this file pins
//!
//! - Canon-lift `() -> string` with `(memory M) (post-return N)` and
//!   NO `(realloc R)` instantiates cleanly (realloc is unused on the
//!   results-only path).
//! - Canon-lift `(param: string) -> ()` MISSING `(realloc R)` still
//!   rejects at bind time with a clear diagnostic — the host would
//!   need realloc to write the string bytes into guest memory.
//! - Canon-lift `(param: string) -> ()` WITH `(realloc R)` (and
//!   `(memory M)`) instantiates cleanly.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use wasmcm_adapter_mock::module::ModuleDescriptor;
use wasmcm_adapter_mock::MockEngine;
use wasmcm_host_api::value::{
    FuncType as CoreFuncType, MemoryType, ValType as CoreValType, Value,
};
use wasmcm_host_api::TrapCode;
use wasmcm_ir::instances::{Origin, ResolvedRef};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, CoreFuncIdx, CoreInstance, CoreMemIdx, CoreModule,
    CoreModuleIdx, Export, ExternAttribute, ExternName, FuncIdx, FuncType, PrimValType,
    SortIdx, SortTag, TypeDef, TypeIdx, ValType,
};
use wasmcm_runtime::{ImportedInstance, Runtime};

// -----------------------------------------------------------------------------
// A "read-only lift" scratch module — exports:
//   - "f"             : the lifted core func (arbitrary shape below)
//   - "memory"        : the guest's linear memory
//   - "cabi_post_return": post-return trampoline (no-op body — the
//                         tests never invoke it)
// A separate "with-param" module also exports "cabi_realloc" so the
// realloc-present variant has something to bind against.
// -----------------------------------------------------------------------------

const READONLY_MODULE_BYTES: &[u8] = b"RESOLVE_CANON_OPTS_CLEANUP_READONLY_MODULE";
const WITH_PARAM_MODULE_BYTES: &[u8] = b"RESOLVE_CANON_OPTS_CLEANUP_PARAM_MODULE";

fn register_readonly_module(engine: &MockEngine) {
    // Core lift shape: `() -> i32` (returns a pointer to the (ptr,len)
    // string tuple in guest memory — `string` results spill because
    // flat_types.len() = 2 > MAX_FLAT_RESULTS = 1).
    let f_ty = CoreFuncType {
        params: vec![],
        results: vec![CoreValType::I32],
    };
    let post_ty = CoreFuncType {
        params: vec![CoreValType::I32],
        results: vec![],
    };

    let descriptor = ModuleDescriptor::builder()
        .export_memory(
            "memory",
            MemoryType {
                is64: false,
                shared: false,
                min_pages: 1,
                max_pages: Some(4),
            },
        )
        .export_func("cabi_post_return", post_ty, move |_ctx, _args| Ok(vec![]))
        .export_func("f", f_ty, move |_ctx, _args| Ok(vec![Value::I32(16)]))
        .build();
    engine.register_module(READONLY_MODULE_BYTES.to_vec(), descriptor);
}

fn register_with_param_module(engine: &MockEngine) {
    // Bump-allocator realloc so a canon-lift over `(string) -> ()`
    // that opts INTO realloc has a real handle to bind against.
    let bump: Arc<Mutex<u32>> = Arc::new(Mutex::new(16));
    let bump_cb = Arc::clone(&bump);
    // Core lift shape: `(i32, i32) -> ()` (the string param flattens
    // to (ptr, len) — 2 slots, well under MAX_FLAT_PARAMS = 16 — so
    // params ride flat, but the string itself is memory-mode and
    // needs realloc for the host to stash the bytes at `ptr`).
    let f_ty = CoreFuncType {
        params: vec![CoreValType::I32, CoreValType::I32],
        results: vec![],
    };
    let realloc_ty = CoreFuncType {
        params: vec![
            CoreValType::I32, // old_ptr
            CoreValType::I32, // old_size
            CoreValType::I32, // align
            CoreValType::I32, // size
        ],
        results: vec![CoreValType::I32],
    };
    let descriptor = ModuleDescriptor::builder()
        .export_memory(
            "memory",
            MemoryType {
                is64: false,
                shared: false,
                min_pages: 1,
                max_pages: Some(4),
            },
        )
        .export_func("cabi_realloc", realloc_ty, move |_ctx, args| {
            let size = match args[3] {
                Value::I32(v) => v as u32,
                _ => return Err(TrapCode::Other("realloc: bad size".into())),
            };
            let align = match args[2] {
                Value::I32(v) => v as u32,
                _ => return Err(TrapCode::Other("realloc: bad align".into())),
            };
            let mut b = bump_cb.lock().unwrap();
            let mask = align.saturating_sub(1);
            *b = (*b + mask) & !mask;
            let ptr = *b;
            *b = ptr + size;
            Ok(vec![Value::I32(ptr as i32)])
        })
        .export_func("f", f_ty, move |_ctx, _args| Ok(vec![]))
        .build();
    engine.register_module(WITH_PARAM_MODULE_BYTES.to_vec(), descriptor);
}

// -----------------------------------------------------------------------------
// Component builder for the read-only-lift shape:
//   `() -> string` canon-lifted with (memory) + optionally
//   (post-return), + optionally (realloc). Realloc is the axis under
//   test — the wit-bindgen shape omits it for read-only lifts.
// -----------------------------------------------------------------------------

fn build_readonly_string_lift_component(realloc: bool, post_return: bool) -> Component {
    let mut c = Component::empty(0);

    // Type 0: func () -> string.
    let ft = TypeDef::Func(FuncType {
        params: Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
        result: Some(ValType::Prim(PrimValType::String)),
        is_async: false,
    });
    c.types.push(ft);
    c.types_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    // Core module + instance.
    c.core_modules.push(CoreModule {
        bytes: Arc::from(READONLY_MODULE_BYTES),
    });
    c.core_modules_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    c.core_instances.push(CoreInstance::Instantiate {
        module: CoreModuleIdx(0),
        args: Box::from([] as [wasmcm_ir::CoreInstantiateArg; 0]),
    });
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    // Aliases for the exports we need.
    let f_str = c.strings.intern("f");
    c.aliases.push(Alias::CoreInstanceExport {
        sort: SortTag::CoreFunc,
        instance: 0,
        name: f_str,
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Alias(0)));

    let post_str = c.strings.intern("cabi_post_return");
    c.aliases.push(Alias::CoreInstanceExport {
        sort: SortTag::CoreFunc,
        instance: 0,
        name: post_str,
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Alias(1)));

    let memory_str = c.strings.intern("memory");
    c.aliases.push(Alias::CoreInstanceExport {
        sort: SortTag::CoreMem,
        instance: 0,
        name: memory_str,
    });
    c.core_mems.push(ResolvedRef::new(Origin::Alias(2)));

    // Canon-lift with opts: (memory 0), optionally (post-return 1),
    // optionally (realloc 0 — reused; unused at bind time).
    let mut opts = CanonOpts::default();
    opts.memory = Some(CoreMemIdx(0));
    if realloc {
        // For the realloc-present variant we cheat and point realloc
        // at the same "f" handle (index 0 in core_funcs). It won't
        // be invoked in a bind-time-only test — we only need the
        // opt to resolve to a handle.
        opts.realloc = Some(CoreFuncIdx(0));
    }
    if post_return {
        opts.post_return = Some(CoreFuncIdx(1));
    }
    c.canon.push(Canon::Lift {
        core_func: CoreFuncIdx(0),
        opts,
        ty: TypeIdx(0),
    });
    c.funcs.push(ResolvedRef::new(Origin::Canon(0)));

    // Component-level export routes through bind_local_export ->
    // resolve_canon_opts.
    c.exports.push(Export {
        name: ExternName {
            name: "read-title".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        target: SortIdx::Func(FuncIdx(0)),
        ascribed: None,
    });

    c
}

// -----------------------------------------------------------------------------
// Component builder for the param-with-string shape:
//   `(param: string) -> ()` canon-lifted with (memory) [+ optionally
//   (realloc)]. The realloc-present variant must succeed; the realloc-
//   missing variant must reject at bind time.
// -----------------------------------------------------------------------------

fn build_string_param_lift_component(with_realloc: bool) -> Component {
    let mut c = Component::empty(0);

    // Type 0: func (param: string) -> ().
    let param_name = c.strings.intern("s");
    let ft = TypeDef::Func(FuncType {
        params: Box::from([(param_name, ValType::Prim(PrimValType::String))]),
        result: None,
        is_async: false,
    });
    c.types.push(ft);
    c.types_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    // Core module + instance.
    c.core_modules.push(CoreModule {
        bytes: Arc::from(WITH_PARAM_MODULE_BYTES),
    });
    c.core_modules_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    c.core_instances.push(CoreInstance::Instantiate {
        module: CoreModuleIdx(0),
        args: Box::from([] as [wasmcm_ir::CoreInstantiateArg; 0]),
    });
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    // Aliases.
    let f_str = c.strings.intern("f");
    c.aliases.push(Alias::CoreInstanceExport {
        sort: SortTag::CoreFunc,
        instance: 0,
        name: f_str,
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Alias(0)));

    let realloc_str = c.strings.intern("cabi_realloc");
    c.aliases.push(Alias::CoreInstanceExport {
        sort: SortTag::CoreFunc,
        instance: 0,
        name: realloc_str,
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Alias(1)));

    let memory_str = c.strings.intern("memory");
    c.aliases.push(Alias::CoreInstanceExport {
        sort: SortTag::CoreMem,
        instance: 0,
        name: memory_str,
    });
    c.core_mems.push(ResolvedRef::new(Origin::Alias(2)));

    // Canon-lift.
    let mut opts = CanonOpts::default();
    opts.memory = Some(CoreMemIdx(0));
    if with_realloc {
        opts.realloc = Some(CoreFuncIdx(1));
    }
    c.canon.push(Canon::Lift {
        core_func: CoreFuncIdx(0),
        opts,
        ty: TypeIdx(0),
    });
    c.funcs.push(ResolvedRef::new(Origin::Canon(0)));

    // Component-level export.
    c.exports.push(Export {
        name: ExternName {
            name: "write-title".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        target: SortIdx::Func(FuncIdx(0)),
        ascribed: None,
    });

    c
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

/// Read-only lift: `() -> string` with `(memory M) (post-return N)`
/// and NO `(realloc R)` must instantiate cleanly. Pre-cleanup this
/// tripped the "requires both (memory) and (realloc)" blanket refusal.
#[test]
fn canon_lift_string_result_without_realloc_resolves_cleanly() {
    let component = build_readonly_string_lift_component(false, true);
    let engine = MockEngine::new();
    register_readonly_module(&engine);
    let mut rt = Runtime::new(engine);
    let imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    rt.instantiate_with_imports(Arc::new(component), imports)
        .expect(
            "canon-lift `() -> string` with (memory M) (post-return N) but NO (realloc R) \
             must resolve cleanly — the guest allocates the return buffer in its own \
             memory and post-return releases it; the host never needs realloc on the \
             results-only path",
        );
}

/// Complement of the above: `() -> string` with `(memory M)` but WITHOUT
/// either realloc OR post-return still binds — post-return omission is
/// a separate concern (surfaces at call time only if the guest ever
/// allocated). Bind-time opts sufficiency does not gate on post-return.
#[test]
fn canon_lift_string_result_without_realloc_or_post_return_binds() {
    let component = build_readonly_string_lift_component(false, false);
    let engine = MockEngine::new();
    register_readonly_module(&engine);
    let mut rt = Runtime::new(engine);
    let imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    rt.instantiate_with_imports(Arc::new(component), imports)
        .expect(
            "canon-lift `() -> string` with only (memory M) must still bind — realloc \
             is not required for a memory-mode RESULT, and post-return absence is a \
             runtime concern (not a bind-time refuse)",
        );
}

/// Host-allocates-for-a-param path: `(param: string) -> ()` MUST
/// reject at bind time when `(realloc R)` is missing — the host has to
/// write the string bytes into guest memory before invoking, and it
/// needs realloc to do so. Diagnostic must mention realloc.
#[test]
fn canon_lift_string_param_without_realloc_rejects_at_bind_time() {
    let component = build_string_param_lift_component(false);
    let engine = MockEngine::new();
    register_with_param_module(&engine);
    let mut rt = Runtime::new(engine);
    let imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    let err = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect_err(
            "canon-lift `(param: string) -> ()` without (realloc R) must reject at bind \
             time — the host needs realloc to write the param bytes into guest memory",
        );
    let msg = format!("{err:?}");
    assert!(
        msg.contains("realloc"),
        "diagnostic should mention realloc, got: {msg}"
    );
}

/// Host-allocates-for-a-param path with realloc supplied: MUST resolve
/// cleanly. Complement of the reject-without-realloc test above.
#[test]
fn canon_lift_string_param_with_realloc_resolves_cleanly() {
    let component = build_string_param_lift_component(true);
    let engine = MockEngine::new();
    register_with_param_module(&engine);
    let mut rt = Runtime::new(engine);
    let imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    rt.instantiate_with_imports(Arc::new(component), imports)
        .expect(
            "canon-lift `(param: string) -> ()` with both (memory M) and (realloc R) \
             must resolve cleanly — the host has everything it needs to build the \
             string param in guest memory",
        );
}
