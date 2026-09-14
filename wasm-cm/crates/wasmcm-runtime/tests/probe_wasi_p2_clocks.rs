//! Probe test: try instantiating wasi_p2_clocks.component.wasm through
//! the runtime. Marked `#[ignore]` so it only runs when explicitly
//! asked for (the fixture lives in the sibling wasi-rs checkout and
//! is not part of the wasmcm workspace's own test corpus).
//!
//! Purpose: as the four M4-carryover gaps close (inline-exports,
//! instantiate-with-args, canon-lower core-func synthesis, dispatcher
//! wiring), this test walks a *real* wit-bindgen-generated component
//! through the runtime and asserts progressively deeper checkpoints.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_parser::parse;
use wasmcm_runtime::{HostCallbackDispatch, HostProviderId, ImportedInstance, Runtime};

#[test]
#[ignore = "requires the sibling wasi-rs dist blob"]
fn wasi_p2_clocks_instantiates_with_host_callbacks() {
    let path: PathBuf =
        "/Users/zacharywhitley/git/wasi-rs/dist/wasi_p2_clocks.component.wasm".into();
    let bytes = std::fs::read(&path).expect("read wasi_p2_clocks fixture");
    let component = parse(&bytes).expect("parse wasi_p2_clocks");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);

    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    let dispatch_prims: HostCallbackDispatch =
        Arc::new(|_func_idx: u32, _args: &[ComponentValue]| {
            Ok(vec![ComponentValue::U64(1_234_567_890)])
        });
    let dispatch_poll: HostCallbackDispatch =
        Arc::new(|_func_idx: u32, _args: &[ComponentValue]| Ok(vec![]));
    imports.insert(
        "wasip2:host/primitives@0.1.0".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 3,
            dispatch: dispatch_prims,
            memory: None,
        },
    );
    imports.insert(
        "wasi:io/poll@0.2.3".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(2),
            num_funcs: 0,
            dispatch: dispatch_poll,
            memory: None,
        },
    );

    let inst = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect("wasi_p2_clocks instantiates");
    // Not asserting on export shape beyond non-empty — the exit
    // criterion is "the sandwich walks it through without bailing".
    assert!(!inst.export_names().is_empty());
}
