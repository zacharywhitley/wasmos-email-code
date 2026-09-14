//! Phase-3 headline deliverable — the empirical demonstration that
//! closes wasmtime issue #13976.
//!
//! # The claim under test
//!
//! When WasmCM owns the Component Model boundary (the portable
//! `wasmtime-core` provider), `wasmcm_runtime_guest.wasm`'s
//! `wasmcm_dispatch_host_func` export is an ordinary Core Wasm export
//! reachable through vanilla `wasmtime::Instance::get_func` /
//! `get_export`. No `wasmtime::component::*` API is involved. No
//! `get_core_export()` helper on wasmtime is needed — because no
//! component boundary exists to breach.
//!
//! # What the test proves
//!
//! 1. `wasmcm_runtime_guest.wasm` is instantiable on the raw-core
//!    substrate exposed by [`WasmtimeCoreRuntime::instantiate_runtime_guest`]
//!    (which composes `hosts/rust`'s `HostedLinker` under the trait
//!    surface). The 47 `env.host_*` primitives from
//!    `wasmcm_host_rust::install_primitives` satisfy the module's
//!    imports; no wasmtime-side component boundary is imposed.
//! 2. `wasmcm_dispatch_host_func` appears in the module's static
//!    export list (via `wasmtime::Module::exports()`) as an ordinary
//!    Core-Wasm function export — the same fact `hosts/rust`'s
//!    `HostedLinker` implicitly relied on when
//!    `crates/wasmcm-runtime-guest/src/exports.rs` declared it with
//!    `#[no_mangle] pub extern "C" fn`.
//! 3. After instantiation, the export is reachable via
//!    `wasmtime::Instance::get_export(...).into_func()` — the plain
//!    Core-Wasm accessor. No wasmtime-side membrane blocks the
//!    lookup.
//! 4. Its type signature matches the runtime-guest declaration:
//!    `(i64, i32, i32, i32, i32, i32) -> i32` — proof it's the
//!    function the callback path actually walks through, not a
//!    same-named accident. The wire is:
//!    `(callback_id: u64, args_frame_ptr: u32, args_frame_len: u32,
//!      out_result_ptr_slot: u32, out_result_len_slot: u32,
//!      out_err_ptr: u32) -> u32`.
//!
//! Together these are the ADR-014 §Consequences claim that the
//! `get_core_export` ask (wasmtime #13976) can be withdrawn. When
//! WasmCM owns CM semantics, wasmtime's own Core-Instance exports are
//! already visible.

use std::path::PathBuf;

use wasmcm_host_wasmtime_core::WasmtimeCoreRuntime;
use wasmcm_runtime_api::{ComponentRuntime, ProviderKind};
use wasmtime::{ExternType, ValType};

fn workspace_root() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop(); // hosts/
    p.pop(); // <workspace>
    p
}

fn runtime_guest_path() -> PathBuf {
    workspace_root().join("target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm")
}

/// The Phase-3 headline test. See the module doc for the full claim.
#[test]
fn wasmcm_dispatch_host_func_is_an_ordinary_core_export() {
    let rt_path = runtime_guest_path();
    if !rt_path.exists() {
        eprintln!(
            "SKIP: runtime-guest not built at {}. Run `cargo build -p \
             wasmcm-runtime-guest --target wasm32-unknown-unknown --release`.",
            rt_path.display()
        );
        return;
    }
    let runtime_bytes = std::fs::read(&rt_path).expect("read runtime-guest wasm");

    // --- 0. Sanity: the provider identifies as wasmtime-core / portable.
    let mut rt = WasmtimeCoreRuntime::new().expect("provider setup");
    let info = rt.describe();
    assert_eq!(info.name, "wasmtime-core");
    assert_eq!(info.kind, ProviderKind::Portable);
    assert_eq!(info.core_runtime, Some("wasmtime"));

    // --- 1. Compile the runtime-guest as a plain Core Wasm module and
    //     confirm the export appears in the module's *static* export
    //     list. This is the strongest statement of "ordinary Core
    //     export" — the module's type descriptor is enough; no
    //     instantiation or store state is required. If wasmtime had
    //     been imposing a component boundary, the export would be
    //     hidden or renamed; it is not.
    let engine = rt.engine().clone();
    let module = wasmtime::Module::from_binary(&engine, &runtime_bytes)
        .expect("compile wasmcm_runtime_guest.wasm as a Core Wasm module");
    let dispatch_export_ty = module
        .exports()
        .find(|e| e.name() == "wasmcm_dispatch_host_func")
        .expect(
            "wasmcm_dispatch_host_func MUST appear in the module's static \
             export list — proves no component boundary hides it",
        );
    let func_ty = match dispatch_export_ty.ty() {
        ExternType::Func(f) => f,
        other => panic!(
            "wasmcm_dispatch_host_func exists but is not a func export \
             (found {other:?}) — the runtime-guest declaration must have \
             drifted from `#[no_mangle] extern \"C\" fn`"
        ),
    };
    // Wire: (u64 callback_id, u32 args_ptr, u32 args_len,
    //        u32 out_result_ptr_slot, u32 out_result_len_slot,
    //        u32 out_err_ptr) -> u32
    let param_tys: Vec<ValType> = func_ty.params().collect();
    let result_tys: Vec<ValType> = func_ty.results().collect();
    assert_eq!(
        param_tys.len(),
        6,
        "wasmcm_dispatch_host_func expected 6 params, got {}: {param_tys:?}",
        param_tys.len(),
    );
    assert!(
        matches!(param_tys[0], ValType::I64),
        "param 0 (callback_id) must be i64, got {:?}",
        param_tys[0]
    );
    for (i, ty) in param_tys.iter().enumerate().skip(1) {
        assert!(
            matches!(ty, ValType::I32),
            "param {i} must be i32, got {ty:?}"
        );
    }
    assert_eq!(
        result_tys.len(),
        1,
        "wasmcm_dispatch_host_func must return one value, got {result_tys:?}"
    );
    assert!(
        matches!(result_tys[0], ValType::I32),
        "return type must be i32, got {:?}",
        result_tys[0]
    );

    // --- 2. Instantiate on the raw-core substrate — the 47
    //     `env.host_*` primitives satisfy every runtime-guest import.
    //     Any residual unknown import is stubbed with a trap; the
    //     module still links because nothing about the instantiation
    //     assumes a component boundary.
    let instance = rt
        .instantiate_runtime_guest(&runtime_bytes)
        .expect("instantiate runtime-guest on wasmtime-core raw substrate");

    // --- 3. `wasmcm_dispatch_host_func` is reachable via ordinary
    //     `Instance::get_export` — the plain Core-Wasm accessor.
    //     wasmtime imposes no membrane here.
    let hosted = rt.hosted_linker_mut();
    let store = &mut hosted.store;
    let export = instance
        .get_export(&mut *store, "wasmcm_dispatch_host_func")
        .expect(
            "instance.get_export(\"wasmcm_dispatch_host_func\") returned None \
             — wasmtime would only hide this export behind a Component Model \
             membrane, which this provider deliberately does not construct",
        );
    let func = export
        .into_func()
        .expect("wasmcm_dispatch_host_func export exists but is not a Func");

    // --- 4. Confirm the same type signature at the instantiated
    //     surface. Matches step 1's module-level check — belt-and-
    //     suspenders that lookup and static declaration agree.
    let ty_at_instance = func.ty(&*store);
    let inst_params: Vec<ValType> = ty_at_instance.params().collect();
    let inst_results: Vec<ValType> = ty_at_instance.results().collect();
    assert_eq!(inst_params.len(), 6);
    assert_eq!(inst_results.len(), 1);
    assert!(matches!(inst_params[0], ValType::I64));
    for (i, ty) in inst_params.iter().enumerate().skip(1) {
        assert!(matches!(ty, ValType::I32), "instance param {i}: {ty:?}");
    }
    assert!(matches!(inst_results[0], ValType::I32));

    // --- 5. Belt-and-suspenders: `get_typed_func` with the exact
    //     signature also succeeds. This is the same accessor the JVM
    //     Endive loader uses (`guest.exports().function("wasmcm_dispatch_host_func")`);
    //     receipts here mean the raw wasmtime API path parallels the
    //     other portable-CM embedders.
    let _typed: wasmtime::TypedFunc<(u64, u32, u32, u32, u32, u32), u32> = instance
        .get_typed_func(&mut *store, "wasmcm_dispatch_host_func")
        .expect(
            "get_typed_func on wasmcm_dispatch_host_func failed — declared \
             wire type disagrees with the runtime-guest #[no_mangle] fn",
        );

    // If we get here, the ADR-014 §Consequences claim is empirically
    // demonstrated: `wasmcm_dispatch_host_func` is an ordinary core
    // export on the wasmtime-core provider, accessible through the
    // standard `wasmtime::Instance` API, with no need for a
    // `get_core_export()` helper.
}
