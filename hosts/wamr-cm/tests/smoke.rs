//! Smoke tests for `wasmcm-cm-host-wamr` under the ADR-014 `HostEngine`
//! shape.
//!
//! 1. **Compile-time**: [`WamrEngine`] is a `HostEngine`. This test
//!    binds `&dyn HostEngine` to a `WamrEngine` so any signature drift
//!    on the trait breaks the crate at build time.
//! 2. **Default-build runtime**: compile / instantiate / call all
//!    report `Error::UnsupportedFeature` with a diagnostic naming the
//!    `--features wamr` gate.
//! 3. **`--features wamr` runtime tests** are `#[ignore]` — they need
//!    WAMR's C sources built (cmake + toolchain), which we don't wire
//!    into CI at this milestone.

use wasmcm_cm_host_wamr::{DispatcherPool, WamrEngine, POOL_SIZE};
use wasmcm_host_api::{Error, HostEngine};

/// Compile-time assertion: `WamrEngine: HostEngine`. If the trait
/// grows (or `WamrEngine` stops satisfying it), the whole crate fails
/// to link the test binary before any body runs.
#[test]
fn wamr_engine_is_a_host_engine() {
    fn assert_is_host_engine<T: HostEngine>() {}
    assert_is_host_engine::<WamrEngine>();

    // Also assert dyn-object-safety so the runtime's `dyn HostEngine`
    // callsites can hold a `WamrEngine`.
    let engine = WamrEngine::new();
    let _dyn: &dyn HostEngine = &engine;
}

#[test]
fn engine_capabilities_reports_interp_defaults() {
    let engine = WamrEngine::new();
    let caps = engine.engine_capabilities();
    // WAMR interp baseline — matches ADR-013's function-by-function
    // table. Bulk-memory + multi-value + reference-types on;
    // SIMD/GC/memory64/tail-call off.
    assert!(caps.multi_value);
    assert!(caps.reference_types);
    assert!(caps.bulk_memory);
    assert!(!caps.simd);
    assert!(!caps.gc);
    assert!(!caps.tail_call);
}

#[test]
fn default_build_compile_reports_unsupported() {
    let engine = WamrEngine::new();
    let wat = br#"
        (module
          (func (export "answer") (result i32)
            i32.const 42))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    let result = engine.compile(&bytes);
    #[cfg(not(feature = "wamr"))]
    match result {
        Err(Error::UnsupportedFeature(msg)) => {
            assert!(
                msg.contains("--features wamr"),
                "diagnostic should name the feature gate: {msg}"
            );
        }
        other => panic!("expected UnsupportedFeature under default build, got {other:?}"),
    }
    #[cfg(feature = "wamr")]
    assert!(
        result.is_ok(),
        "compile should succeed under --features wamr"
    );
}

#[test]
fn create_host_func_reports_blocker2_diagnostic() {
    use core::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let engine = WamrEngine::new();
    let counter = Arc::new(AtomicUsize::new(0));
    let counter_cb = counter.clone();
    let cb: wasmcm_host_api::HostFuncCallback = Arc::new(move |_args| {
        counter_cb.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    });
    let ty = wasmcm_host_api::FuncType {
        params: Vec::new(),
        results: Vec::new(),
    };
    let result = engine.create_host_func(ty, cb);
    match result {
        Err(Error::UnsupportedFeature(msg)) => {
            assert!(
                msg.contains("dispatcher-pool") || msg.contains("Blocker-2"),
                "diagnostic should reference the Blocker-2 follow-up: {msg}"
            );
        }
        other => panic!("expected UnsupportedFeature (Blocker-2 follow-up), got {other:?}"),
    }
    // The callback must not have fired — the engine rejected the
    // registration before dispatch could run.
    assert_eq!(counter.load(Ordering::SeqCst), 0);
}

#[test]
fn dispatcher_pool_capacity_matches_adr() {
    let pool = DispatcherPool::new();
    for i in 0..POOL_SIZE {
        assert!(pool.reserve(i as u64).is_ok());
    }
    // Overflow surfaces the pool ceiling per ADR-013 Blocker 2.
    assert!(pool.reserve(9999).is_err());
}

#[test]
fn engine_carries_dispatcher_pool_at_full_capacity() {
    let engine = WamrEngine::new();
    // The engine constructs its own pool at ADR-013 Blocker-2 capacity.
    let pool = engine.dispatcher_pool();
    for i in 0..POOL_SIZE {
        assert!(pool.reserve(i as u64).is_ok());
    }
    assert!(pool.reserve(9999).is_err());
}

#[test]
#[ignore = "requires --features wamr and WAMR C sources built via cmake"]
fn wamr_compile_instantiate_call_answer() {
    let engine = WamrEngine::new();
    let wat = br#"
        (module
          (func (export "answer") (result i32)
            i32.const 42))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    let module = engine.compile(&bytes).expect("compile");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let func = engine
        .instance_export_func(instance, "answer")
        .expect("instance_export_func")
        .expect("export present");
    let results = engine.call(func, &[]).expect("call");
    assert_eq!(results.len(), 1);
    match results[0] {
        wasmcm_host_api::Value::I32(v) => assert_eq!(v, 42),
        other => panic!("unexpected return: {other:?}"),
    }
}
