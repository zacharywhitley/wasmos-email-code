//! Wall 28p wasmtime-side reproducer — SKELETON.
//!
//! Step 1 of `docs/wall-28p-root-cause-hunt-plan.md`.
//!
//! Wall 28p is the `crate::drop_safe::drop_component_value_vec`
//! mitigation shipped in the runtime-guest — `Vec::drop(args)` in
//! `wasmcm_call_export_v2` trips dlmalloc's `validate_size`, but a
//! functionally-identical `alloc::alloc::dealloc(ptr, layout)`
//! after `mem::forget(args)` succeeds. The mitigation works
//! reliably; the true cause (some earlier Rust allocation OOB-writing
//! into a chunk that ends up on a dlmalloc bin free-list) has not
//! been located.
//!
//! This test SHOULD reproduce the trap under wasmtime — the same
//! runtime-guest + vtk-component + call sequence that traps in
//! Chrome should trap here. If it does, the next investigator gains
//! a debugger-attachable reproducer + can run this whole test suite
//! under valgrind / miri / lldb without the browser + JSPI + WebGPU
//! surface area.
//!
//! Marked `#[ignore]` because the wire-up is incomplete — see the
//! MISSING blocks below. Un-ignore once each block is filled in.

#![allow(dead_code, unused_imports, clippy::items_after_statements)]

use std::path::PathBuf;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_host_api::HostEngine;

/// Path to the built runtime-guest.wasm — the shim that interprets
/// the vtk-component. In this workspace this artifact is checked
/// into the wit-js-bindgen sibling repo and re-used by cornerstone-wasm's
/// facade-mirror.
fn runtime_guest_wasm_path() -> PathBuf {
    let home = std::env::var("HOME").expect("HOME set");
    PathBuf::from(home)
        .join("git/wit-js-bindgen/examples/wasmos-browser/runtime-guest/wasmcm_runtime_guest.wasm")
}

/// Path to the vtk-component. Facade-mirror serves this via a
/// decomposed core-modules pack; for the wasmtime reproducer we use
/// the pre-decompose monolithic wasm.
fn vtk_component_with_webgpu_path() -> PathBuf {
    let home = std::env::var("HOME").expect("HOME set");
    PathBuf::from(home).join("git/vtk-wasm/component/out/vtk-component-with-webgpu.wasm")
}

/// The failing call captured from the facade-render-probe. Recorded
/// as diag-ring entry `seq=116 CALL_EXPORT_ENTER argLen=58` on the
/// trapping fiber. See `docs/wall-28p-root-cause-hunt-plan.md`
/// step 1 for how these bytes were obtained.
///
/// MISSING: capture the exact bytes. The probe records only the
/// LENGTH (58); the bytes themselves live in dispatch scratch and
/// are freed by the time the ring gets dumped. Concretely: add a
/// diag op that also records the first N bytes of the arg frame at
/// the top of `wasmcm_call_export_v2`, rerun the probe, and paste
/// the bytes here.
const TRAPPING_CALL_ARG_FRAME: &[u8] = &[
    // TODO: 58 bytes captured from the facade-render-probe.
];

/// The instance handle + export name for the trapping call. Both
/// are visible in the probe checkpoints — instance=1, export name
/// is one of the vtk-session `session.invoke` re-exports (the WIT
/// wrapper resolves the method name from the arg frame's first
/// value; the name that shows up in the ring is the mangled
/// "session.invoke" surface).
const TRAPPING_INSTANCE_HANDLE: u32 = 1;
const TRAPPING_EXPORT_NAME: &str = "session.invoke";

#[test]
#[ignore = "wall 28p reproducer skeleton — see MISSING blocks"]
fn wall_28p_reproduce_dlmalloc_trap() {
    // --------------------------------------------------------------
    // 1. Boot wasmtime + parse the runtime-guest + vtk-component.
    // --------------------------------------------------------------
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");

    let runtime_guest_bytes =
        std::fs::read(runtime_guest_wasm_path()).expect("runtime-guest.wasm present");
    let _runtime_guest_module = engine
        .compile(&runtime_guest_bytes)
        .expect("runtime-guest.wasm compiles");

    let vtk_bytes = std::fs::read(vtk_component_with_webgpu_path())
        .expect("vtk-component-with-webgpu.wasm present");
    // vtk-component-with-webgpu.wasm is a WIT-component (not a core
    // module) — the compile call above needs to route it through
    // the component-model parser. The wasmtime-core adapter exposes
    // `compile_component` for this; wire it here once the entry
    // point stabilises.
    let _ = vtk_bytes;

    // --------------------------------------------------------------
    // 2. Register the 21 providers the facade-mirror wires.
    // --------------------------------------------------------------
    // MISSING: the provider set + their WIT interface types. Source
    // of truth is `~/git/cornerstone-wasm/packages/demo-substrate/src/dicom/runtime-guest-boot.ts`
    // — enumerate every `registerHostProvider(...)` call and add its
    // shim here. For the reproducer, host-callback bodies that would
    // reach WebGPU can be SYNCHRONOUS STUBS returning constant values
    // — the trap fires in the return path of the interpreter, not in
    // the WebGPU call itself.

    // --------------------------------------------------------------
    // 3. Drive wasmcm_call_export_v2 with the trapping argLen=58 frame.
    // --------------------------------------------------------------
    assert!(
        !TRAPPING_CALL_ARG_FRAME.is_empty(),
        "TRAPPING_CALL_ARG_FRAME bytes missing — see MISSING block above",
    );

    // MISSING: call wasmcm_call_export_v2 through the wasmtime store
    // with (instance=TRAPPING_INSTANCE_HANDLE, name=TRAPPING_EXPORT_NAME,
    // arg_frame=TRAPPING_CALL_ARG_FRAME). The test PASSES if the
    // call TRAPS with the same dlmalloc panic-message the browser
    // sees (`dlmalloc.rs:1207: assertion failed: psize <= size + max_overhead`).
    //
    // Success criterion:
    //   let result = engine.call(...);
    //   assert!(matches!(result, Err(TrapCode::Unreachable)));
    //   assert!(engine.last_panic_message().contains("psize <= size + max_overhead"));

    unimplemented!("wire steps 2 + 3 per the MISSING blocks above");
}

/// Regression companion: exercise the SAME call flow with Wall 28p's
/// mitigation active (the current shipping state). Should succeed.
/// If the main test above starts trapping, this one should still
/// succeed — that's the point of Wall 28p.
#[test]
#[ignore = "requires the same wire-up as wall_28p_reproduce_dlmalloc_trap"]
fn wall_28p_mitigation_succeeds_on_same_call() {
    // Same setup as above, but expect Ok(_). Uses the current
    // runtime-guest.wasm with Wall 28p's drop_safe helper in place.
    unimplemented!("wire same as wall_28p_reproduce_dlmalloc_trap");
}
