//! End-to-end smoke test: `wasmos-runtime-api` → LTS adapter →
//! wasmtime 48 → back through the API.
//!
//! This is the Phase 1b validation loop starting. Any awkwardness
//! observed while writing these tests becomes a
//! `TODO(phase-1b, workload=hello-world)` marker in the api crate,
//! and the api crate gets refined until the tests read naturally.
//!
//! Findings from this first pass:
//!
//! 1. Constructing `ComponentSource::Bytes` requires a
//!    `bytes::Bytes` — feels fine, since the workspace already
//!    standardises on `bytes::Bytes` for zero-copy HTTP handoff.
//! 2. `Runtime::metadata()` returning `&RuntimeMetadata` (not a
//!    clone) reads naturally — consumers frequently want to inspect
//!    without paying for a clone.
//! 3. `compile_component` returning `RuntimeResult<CompiledComponent>`
//!    reads naturally. No sign that the async surface is a mismatch
//!    (wasmtime's own `Component::from_binary` is sync, but wrapping
//!    it in `async fn` is trivial and lets future adapters that
//!    need to `.await` on I/O keep the same signature).
//! 4. `CompiledComponent` being opaque means the test can only
//!    check `name()` — that's fine at Phase 2a; the real validation
//!    is that the pipeline compiles a real Wasm component without
//!    the caller needing to name a single `wasmtime::` type.

use bytes::Bytes;

use wasmos_runtime_api::capability::well_known::{WASI_P2, WASM_COMPONENT_MODEL};
use wasmos_runtime_api::config::RuntimeConfig;
use wasmos_runtime_api::{ComponentSource, Runtime, RuntimeCapabilities, RuntimeChannel};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// The smallest valid Wasm component — an empty component whose only
/// export is the component-model core. `wat::parse_str` renders this
/// to bytes at test time; the adapter compiles it end-to-end.
const MINIMAL_COMPONENT_WAT: &str = "(component)";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compile_a_minimal_component_end_to_end() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig {
        async_support: true,
        ..Default::default()
    })
    .expect("engine construction");

    // ADR §Decision — this test file has ZERO `use wasmtime::…`. The
    // architectural invariant is that consumers program against the
    // abstraction, never the underlying runtime.
    let bytes = Bytes::from(wat::parse_str(MINIMAL_COMPONENT_WAT).unwrap());
    let source = ComponentSource::Bytes {
        bytes,
        name: Some("minimal".to_string()),
    };

    let compiled = runtime
        .compile_component(source, Default::default())
        .await
        .expect("compile minimal component");

    assert_eq!(compiled.name(), "minimal");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_metadata_matches_adapter_identity() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");
    let meta = runtime.metadata();

    assert_eq!(meta.api_version.get(), 1);
    assert_eq!(&*meta.implementation, "wasmtime");
    assert_eq!(&*meta.implementation_version, "48.0.1");
    assert_eq!(meta.channel, RuntimeChannel::Lts);
    assert!(meta.adapter.starts_with("wasmos-runtime-wasmtime-v48 "));

    // ADR §12 — capability testing, not version testing.
    assert!(meta.capabilities().contains(&WASM_COMPONENT_MODEL));
    assert!(meta.capabilities().contains(&WASI_P2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn constructor_rejects_missing_capabilities() {
    // Require a capability the LTS adapter deliberately does NOT
    // declare. `wasi:p3` is the edge adapter's job — the LTS
    // adapter explicitly excludes it from `default_capabilities()`.
    // (This test used to use `wasmos:fuel` as the example, but
    // that capability got declared in the 2026-09-16 build_engine
    // consume_fuel(true) change.)
    let required =
        RuntimeCapabilities::from_iter([wasmos_runtime_api::capability::well_known::WASI_P3]);

    let err = WasmtimeV48Runtime::new(RuntimeConfig {
        required_capabilities: Some(required),
        ..Default::default()
    })
    .expect_err("should fail on missing capability");

    // Error carries the required capability + a snapshot of what IS
    // available (ADR §57).
    match err {
        wasmos_runtime_api::RuntimeError::CapabilityUnavailable(inner) => {
            assert_eq!(inner.required.as_str(), "wasi:p3");
            assert!(!inner.available.is_empty());
            assert!(inner.available.contains(&WASM_COMPONENT_MODEL));
        }
        other => panic!("expected CapabilityUnavailable, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn precompiled_from_wrong_runtime_is_rejected() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");

    let source = ComponentSource::Precompiled {
        bytes: Bytes::from_static(b"pretend-precompiled-bytes"),
        runtime: "wasmer".to_string(),
        runtime_version: "6.0.0".to_string(),
        name: Some("fake".to_string()),
    };

    let err = runtime
        .compile_component(source, Default::default())
        .await
        .expect_err("should reject cross-runtime precompiled");

    match err {
        wasmos_runtime_api::RuntimeError::Compilation(inner) => {
            assert!(inner.message.contains("wasmer"), "{}", inner.message);
            assert!(inner.message.contains("48.0.1"), "{}", inner.message);
        }
        other => panic!("expected Compilation error, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compile_invalid_bytes_returns_compilation_error() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");

    let source = ComponentSource::Bytes {
        bytes: Bytes::from_static(b"not wasm at all"),
        name: Some("garbage".to_string()),
    };

    let err = runtime
        .compile_component(source, Default::default())
        .await
        .expect_err("should fail to compile garbage");

    // ADR §16 — wasmtime::Error MUST NOT surface. The error is a
    // RuntimeError::Compilation with a message the wasmtime layer
    // produced, but the wasmtime type is not exposed.
    match err {
        wasmos_runtime_api::RuntimeError::Compilation(_) => {}
        other => panic!("expected Compilation, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compile_a_minimal_core_module() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");

    // The smallest valid core module.
    let bytes = Bytes::from(wat::parse_str("(module)").unwrap());
    let source = ComponentSource::Bytes {
        bytes,
        name: Some("empty-module".to_string()),
    };

    let compiled = runtime
        .compile_module(source, Default::default())
        .await
        .expect("compile empty module");

    assert_eq!(compiled.name(), "empty-module");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepts_profiling_strategy_none_on_every_platform() {
    // Phase 8c — the `None` variant must succeed on every platform.
    // Non-None variants (JitDump/PerfMap/VTune) are platform-specific
    // (JitDump needs Linux perf, VTune needs Intel VTune, PerfMap
    // needs a perf-capable Linux) and MAY legitimately fail at
    // engine construction with a clean Internal error naming the
    // unsupported strategy. That's correct behaviour — the ADR §12
    // capability model gives operators a way to test support
    // upfront; the ProfilingStrategy enum is the request shape.
    use wasmos_runtime_api::config::ProfilingStrategy;

    let cfg = RuntimeConfig {
        profiling: ProfilingStrategy::None,
        ..Default::default()
    };
    let _runtime =
        WasmtimeV48Runtime::new(cfg).expect("None strategy must succeed on every platform");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepts_platform_specific_profiling_strategies_or_fails_cleanly() {
    // The remaining ProfilingStrategy variants either succeed
    // (host has the right tooling installed) or fail with a
    // Compilation/Internal error naming the strategy — never a
    // panic, never silent-drop-the-field.
    use wasmos_runtime_api::config::ProfilingStrategy;

    for strategy in [
        ProfilingStrategy::PerfMap,
        ProfilingStrategy::JitDump,
        ProfilingStrategy::VTune,
    ] {
        let cfg = RuntimeConfig {
            profiling: strategy,
            ..Default::default()
        };
        match WasmtimeV48Runtime::new(cfg) {
            Ok(_) => {}
            Err(wasmos_runtime_api::RuntimeError::Internal(_))
            | Err(wasmos_runtime_api::RuntimeError::Compilation(_)) => {}
            Err(other) => panic!(
                "construct with {strategy:?} produced an unexpected error variant: {other:?}"
            ),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepts_ondemand_allocation_strategy() {
    // Phase 8d — OnDemand is the default; every platform must
    // accept it, whether pooling is compiled in or not.
    use wasmos_runtime_api::config::AllocationStrategy;
    let cfg = RuntimeConfig {
        allocation_strategy: AllocationStrategy::OnDemand,
        ..Default::default()
    };
    let _ = WasmtimeV48Runtime::new(cfg).expect("OnDemand must construct");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepts_pooling_allocation_with_tuning() {
    // Phase 8d — Pooling with a specific cap set. Adapter should
    // pass every provided knob through to
    // PoolingAllocationConfig without silently dropping any.
    use wasmos_runtime_api::config::{AllocationStrategy, PoolingConfig};
    let cfg = RuntimeConfig {
        allocation_strategy: AllocationStrategy::Pooling(PoolingConfig {
            max_component_instances: Some(16),
            max_memories: Some(32),
            max_memory_bytes: Some(64 * 1024 * 1024),
        }),
        ..Default::default()
    };
    let _ = WasmtimeV48Runtime::new(cfg).expect("Pooling with knobs must construct");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pooling_with_defaults_uses_wasmtime_defaults() {
    // Phase 8d — Pooling with every knob at None. Adapter uses
    // wasmtime's own PoolingAllocationConfig::default(). Verifies
    // the "unset = inherit" contract works — an all-None Pooling
    // value is legal and equivalent to "pool with default sizing".
    use wasmos_runtime_api::config::{AllocationStrategy, PoolingConfig};
    let cfg = RuntimeConfig {
        allocation_strategy: AllocationStrategy::Pooling(PoolingConfig::default()),
        ..Default::default()
    };
    let _ = WasmtimeV48Runtime::new(cfg).expect("default Pooling must construct");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_shared_memory_returns_a_handle_with_expected_size() {
    // Phase 8e — allocate a shared memory of (2, 4) pages, verify
    // the handle reports the initial size correctly. Zero `use
    // wasmtime::...` in this test file — the whole point is that a
    // consumer creating shared memory never names wasmtime types.
    use wasmos_runtime_api::shared_memory::{SharedMemoryDescriptor, WASM_PAGE_SIZE};
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");
    let handle = runtime
        .create_shared_memory(SharedMemoryDescriptor::new(2, 4))
        .await
        .expect("create_shared_memory");
    assert_eq!(handle.size_pages(), 2, "initial size must equal min_pages");
    assert_eq!(
        handle.data_size_bytes(),
        2 * WASM_PAGE_SIZE,
        "byte count must be min_pages * WASM_PAGE_SIZE",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_shared_memory_rejects_max_below_min() {
    // Phase 8e — descriptor validation happens adapter-side (the
    // api crate deliberately defers). max_pages < min_pages must
    // surface as a portable RuntimeError::Internal, not blow up
    // inside wasmtime with a stray error.
    use wasmos_runtime_api::shared_memory::SharedMemoryDescriptor;
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");
    let err = runtime
        .create_shared_memory(SharedMemoryDescriptor::new(4, 2))
        .await
        .expect_err("max_pages < min_pages must be rejected");
    let msg = err.to_string();
    assert!(
        msg.contains("max_pages"),
        "error should name max_pages: {msg}"
    );
    assert!(
        msg.contains("min_pages"),
        "error should name min_pages: {msg}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_memory_handle_can_be_cloned_and_shares_the_backing() {
    // Phase 8e — the opaque handle's Arc backing means multiple
    // owners share the same allocation. Girder's TVM shared-region
    // path holds one handle per guest imported into the region; the
    // clone must not deep-copy or reallocate.
    use wasmos_runtime_api::shared_memory::SharedMemoryDescriptor;
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");
    let h1 = runtime
        .create_shared_memory(SharedMemoryDescriptor::new(1, 2))
        .await
        .expect("create_shared_memory");
    let h2 = h1.clone_handle();
    assert_eq!(h1.size_pages(), h2.size_pages());
    // The two handles point at the same trait object (same pointer
    // address behind the Arc).
    let p1 = h1.as_any() as *const _ as *const ();
    let p2 = h2.as_any() as *const _ as *const ();
    assert_eq!(p1, p2, "cloning must share the backing, not deep-copy");
}
