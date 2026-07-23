//! Probe test: try instantiating sandwich.component.wasm (the
//! `wac plug`-composed clock_reader + wasi_p2_clocks) through the
//! runtime. Marked `#[ignore]` so it only runs on explicit request —
//! the fixture lives in the sibling wasi-p2-rs checkout and is not
//! part of the wasmcm workspace's own test corpus.
//!
//! Landing Walls 10a / 10b / 10c pushes this probe past every gap
//! documented for `WasmcmFullSandwichTest.sandwichSketch`; whatever
//! error surfaces next pins the next wall (Wall 11) that stands
//! between the composed sandwich and end-to-end success.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_parser::parse;
use wasmcm_runtime::{HostCallbackDispatch, HostProviderId, ImportedInstance, Runtime};

#[test]
#[ignore = "requires the sibling wasi-p2-rs dist blob"]
fn sandwich_component_instantiate_probe() {
    let path: PathBuf =
        "/Users/zacharywhitley/git/wasi-p2-rs/dist/sandwich.component.wasm".into();
    let bytes = std::fs::read(&path).expect("read sandwich fixture");
    let component = parse(&bytes).expect("parse sandwich");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);

    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    let dispatch_prims: HostCallbackDispatch = Arc::new(
        |idx: u32, _args: &[ComponentValue]| -> Result<Vec<ComponentValue>, _> {
            Ok(vec![ComponentValue::U64(1_234_567_890 + u64::from(idx))])
        },
    );
    let dispatch_poll: HostCallbackDispatch =
        Arc::new(|_idx: u32, _args: &[ComponentValue]| Ok(vec![]));
    imports.insert(
        "wasip2:host/primitives@0.1.0".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 3,
            dispatch: dispatch_prims,
        },
    );
    imports.insert(
        "wasi:io/poll@0.2.3".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(2),
            num_funcs: 0,
            dispatch: dispatch_poll,
        },
    );

    let res = rt.instantiate_with_imports(Arc::new(component), imports);
    match res {
        Ok(inst) => {
            eprintln!("OK: sandwich instantiated");
            eprintln!("exports: {:?}", inst.export_names());
        }
        Err(e) => {
            eprintln!("ERR: {e:?}");
            // Do not panic — this probe is a diagnostic tool. The
            // assertion is deliberately loose so a caller sweeping
            // this probe under `cargo test --ignored` sees where the
            // next wall lives without a red X halting a broader
            // integration run.
        }
    }
}
