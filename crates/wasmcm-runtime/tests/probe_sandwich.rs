//! Probe test: instantiate + invoke `elapsed(0)` on
//! sandwich.component.wasm (the `wac plug`-composed clock_reader +
//! wasi_p2_clocks) through the runtime. Marked `#[ignore]` when the
//! sibling wasi-rs dist blob is not present; the fixture lives in
//! that checkout and is not part of the wasmcm workspace's own test
//! corpus.
//!
//! Walls 10a / 10b / 10c + Wall 11 close the composed-sandwich path:
//! canon-lower target for the consumer's `wasi:clocks/monotonic-clock`
//! import resolves through the projected shim's Origin::Import
//! re-exports to the provider's canon-lifted core func. Invoking
//! `elapsed(0)` then drives:
//!
//! ```text
//! consumer.elapsed
//!   -> canon-lift on core `elapsed`
//!   -> core `elapsed` calls imported `wasi:clocks/monotonic-clock.now`
//!   -> canon-lower core func = provider's `#now` core func directly
//!   -> provider's `#now` calls imported
//!      `wasip2:host/primitives.clock-monotonic-now-ns`
//!   -> caller-supplied HostCallback dispatch returns a u64
//! ```

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_parser::parse;
use wasmcm_runtime::{HostCallbackDispatch, HostProviderId, ImportedInstance, Runtime};

fn sandwich_blob_path() -> Option<PathBuf> {
    let p: PathBuf = "/Users/zacharywhitley/git/wasi-rs/dist/sandwich.component.wasm".into();
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

#[test]
fn sandwich_component_instantiate_and_call_elapsed() {
    let Some(path) = sandwich_blob_path() else {
        // No `#[ignore]` — the test self-skips when the sibling
        // dist blob isn't present. Wall 11 landed the composed-
        // sandwich end-to-end wire, so on hosts where the blob IS
        // present the test asserts the receipt (see body below).
        eprintln!("SKIP: sandwich fixture not present at expected path");
        return;
    };
    let bytes = std::fs::read(&path).expect("read sandwich fixture");
    let component = parse(&bytes).expect("parse sandwich");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);

    // Router: `clock-monotonic-now-ns` returns a monotonically
    // increasing u64 so `elapsed(base=0)` = second-call - 0 > 0. The
    // sandwich's `elapsed` calls `now` exactly once, so a two-shot
    // sequence (base=0, then observation) gives base=0 and now=1000.
    // We serve `now` from a counter to keep the receipt deterministic.
    let now_counter = Arc::new(AtomicUsize::new(1));
    let now_counter_captured = Arc::clone(&now_counter);
    let dispatch_prims: HostCallbackDispatch = Arc::new(
        move |idx: u32, _args: &[ComponentValue]| -> Result<Vec<ComponentValue>, _> {
            // Slot 0 = clock-monotonic-now-ns per wasip2:host/primitives
            // wire order in the sandwich's provider.
            match idx {
                0 => {
                    let v = now_counter_captured.fetch_add(1000, Ordering::SeqCst) as u64;
                    Ok(vec![ComponentValue::U64(v)])
                }
                2 => Ok(vec![ComponentValue::U64(1)]),
                // Slot 1 = clock-wall-now-ns; default arm covers
                // both that and any surprise slot with a benign 0.
                _ => Ok(vec![ComponentValue::U64(0)]),
            }
        },
    );
    let dispatch_poll: HostCallbackDispatch =
        Arc::new(|_idx: u32, _args: &[ComponentValue]| Ok(vec![]));
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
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

    let mut inst = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect("Wall 11: sandwich must instantiate end-to-end");
    let names = inst.export_names();
    assert!(
        names.contains(&"elapsed"),
        "expected 'elapsed' export, got {names:?}"
    );

    let res = inst
        .call_export(rt.engine_mut(), "elapsed", &[ComponentValue::U64(0)])
        .expect("Wall 11 sandwich: elapsed(0) must return a u64");
    assert_eq!(res.len(), 1);
    let ComponentValue::U64(v) = res[0] else {
        panic!("expected U64 result, got {:?}", res[0]);
    };
    assert!(
        v > 0,
        "elapsed(0) should be positive (got {v}) — the host callback \
         returned {} on the first call",
        now_counter.load(Ordering::SeqCst) - 1000,
    );
}
