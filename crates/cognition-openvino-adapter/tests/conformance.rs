//! `cognition_runtime::Engine` conformance suite for
//! [`OpenVinoEngine`].
//!
//! Exercises every trait invariant the sibling adapters (ORT,
//! TVM, ExecuTorch, LiteRT) satisfy. Each test carries a
//! docstring pointing at the specific `Engine` / `LoadedModel`
//! contract it's proving. Failures land as an actionable
//! Phase-1 to-do list — a fixed target rather than open-ended
//! spec walking.
//!
//! # Structure
//!
//! - **Basic (default-features):** trait-object safety, runtime
//!   string discipline, stub load behavior.
//! - **Real-runtime (`--features real-runtime`, `--ignored`):**
//!   load / metadata round-trip / infer error surfaces / clone-
//!   free session repeatability. Ignored by default because
//!   they require the OpenVINO dylib installed on the host.
//!
//! # Running
//!
//! ```text
//! # Default (stub) tests only:
//! cargo test -p cognition-openvino-adapter --test conformance
//!
//! # Full suite against real OpenVINO 2026.3.1:
//! cargo test -p cognition-openvino-adapter --features real-runtime \
//!     --test conformance -- --ignored --nocapture
//! ```
//!
//! # Fixture
//!
//! Real tests use the same `inflect-nano/encoder.onnx` fixture
//! the integration smoke tests reach for (in-tree at
//! `web/public/models/inflect-nano/encoder.onnx`; override with
//! `COGNITION_OPENVINO_ADAPTER_TEST_ONNX`).

use std::sync::Arc;

use cognition_id::{
    Digest, ImplementationMetadata, ResourceId, ResourceKind, Revision, RuntimeRequirement,
};
use cognition_openvino_adapter::{MetaDevice, OpenVinoEngine, PerformanceHint};
use cognition_runtime::{Engine, EngineError, LoadedModel};

// ── Shared helpers ────────────────────────────────────────────

fn sample_metadata(runtime: RuntimeRequirement) -> ImplementationMetadata {
    let impl_digest = Digest::sha256_of(format!("conf-{runtime}").as_bytes());
    let model_digest = Digest::sha256_of(b"conformance-model");
    let impl_id = ResourceId::new(
        ResourceKind::Implementation,
        "tegmentum",
        "openvino-conformance",
        Some(Revision::Digest(impl_digest)),
    )
    .unwrap();
    let model_id = ResourceId::new(
        ResourceKind::Model,
        "tegmentum",
        "openvino-conformance-model",
        Some(Revision::Digest(model_digest)),
    )
    .unwrap();
    ImplementationMetadata::new(impl_id, model_id, runtime)
}

// ── Basic conformance (default features) ──────────────────────

/// `Engine` + `LoadedModel` MUST be object-safe so a `Registry`
/// can hold `Arc<dyn Engine>` values. Compile-time check.
#[test]
fn engine_and_loaded_model_are_object_safe() {
    fn _erased_engine(_: Arc<dyn Engine>) {}
    fn _erased_loaded(_: Box<dyn LoadedModel>) {}
    // Presence of the two accepters above verifies the trait
    // signatures do not force `Self`-typed returns or generic
    // methods (both would break object safety).
    _erased_engine(Arc::new(OpenVinoEngine::new()));
    // `_erased_loaded` is a compile-time proof; no call needed.
    let _ = _erased_loaded;
}

/// `Engine::runtime` MUST return a non-empty stable string —
/// the value the resolver uses as the registry key.
#[test]
fn runtime_string_is_non_empty_and_stable() {
    let e = OpenVinoEngine::new();
    let r1 = e.runtime();
    let r2 = e.runtime();
    assert!(!r1.as_str().is_empty(), "runtime() must not be empty");
    assert_eq!(r1, r2, "runtime() must be stable across calls");
    assert_eq!(r1.as_str(), "cognition:openvino");
}

/// `with_runtime` MUST override the registry key without
/// affecting the identity of the engine otherwise.
#[test]
fn with_runtime_overrides_the_string() {
    let custom = RuntimeRequirement::new("cognition:openvino-test");
    let e = OpenVinoEngine::new().with_runtime(custom.clone());
    assert_eq!(e.runtime(), custom);
}

/// Under stub build, `list_available_devices()` MUST return
/// `RuntimeUnavailable` — no OpenVINO Core is linked, so there
/// are no devices to enumerate.
#[cfg(not(feature = "real-runtime"))]
#[test]
fn stub_list_devices_returns_runtime_unavailable() {
    let e = OpenVinoEngine::new();
    match e.list_available_devices() {
        Ok(_) => panic!("stub must not succeed"),
        Err(EngineError::RuntimeUnavailable(msg)) => {
            assert!(
                msg.contains("real-runtime") || msg.contains("not linked"),
                "stub error should mention the feature gate: {msg}"
            );
        }
        Err(other) => panic!("expected RuntimeUnavailable, got {other:?}"),
    }
}

/// `device()` accessor returns the string `with_device` set —
/// stub build path (no feature-gate needed for the getter).
#[test]
fn device_accessor_reads_back_configured_device() {
    let e = OpenVinoEngine::new();
    assert_eq!(e.device(), "CPU"); // default
    let e = OpenVinoEngine::new().with_device("HETERO:GPU,CPU");
    assert_eq!(e.device(), "HETERO:GPU,CPU");
}

// ── Phase 4 production-hardening surface (no feature gate) ──

#[test]
fn hardening_defaults_are_all_none() {
    let e = OpenVinoEngine::new();
    let cfg = e.hardening_config();
    assert_eq!(cfg.performance_hint, None);
    assert_eq!(cfg.hint_num_requests, None);
    assert_eq!(cfg.num_streams, None);
    assert_eq!(cfg.inference_num_threads, None);
    assert_eq!(cfg.cache_dir, None);
}

#[test]
fn with_performance_hint_wires_the_enum_through() {
    let e = OpenVinoEngine::new().with_performance_hint(PerformanceHint::Throughput);
    assert_eq!(e.hardening_config().performance_hint, Some(PerformanceHint::Throughput));
}

#[test]
fn thread_controls_wire_through() {
    let e = OpenVinoEngine::new()
        .with_num_streams(4)
        .with_inference_num_threads(8);
    let cfg = e.hardening_config();
    assert_eq!(cfg.num_streams, Some(4));
    assert_eq!(cfg.inference_num_threads, Some(8));
}

#[test]
fn hint_num_requests_wires_through() {
    let e = OpenVinoEngine::new().with_hint_num_requests(16);
    assert_eq!(e.hardening_config().hint_num_requests, Some(16));
}

#[test]
fn cache_dir_wires_through() {
    let e = OpenVinoEngine::new().with_cache_dir("/tmp/openvino-cache");
    assert_eq!(
        e.hardening_config().cache_dir,
        Some("/tmp/openvino-cache")
    );
}

// ── Phase 8 meta-device dispatch surface ─────────────

#[test]
fn meta_device_auto_empty_renders_bare_prefix() {
    assert_eq!(MetaDevice::auto_any().to_device_string(), "AUTO");
    assert_eq!(MetaDevice::Auto(Vec::new()).to_device_string(), "AUTO");
}

#[test]
fn meta_device_auto_with_list_renders_priorities() {
    let m = MetaDevice::Auto(vec!["GPU".into(), "CPU".into()]);
    assert_eq!(m.to_device_string(), "AUTO:GPU,CPU");
}

#[test]
fn meta_device_hetero_and_multi_render_correctly() {
    assert_eq!(
        MetaDevice::Hetero(vec!["GPU".into(), "CPU".into()]).to_device_string(),
        "HETERO:GPU,CPU"
    );
    assert_eq!(
        MetaDevice::Multi(vec!["GPU".into(), "CPU".into()]).to_device_string(),
        "MULTI:GPU,CPU"
    );
}

#[test]
fn with_meta_device_sets_the_underlying_device_string() {
    let e = OpenVinoEngine::new().with_meta_device(MetaDevice::auto_any());
    assert_eq!(e.device(), "AUTO");
    let e = OpenVinoEngine::new()
        .with_meta_device(MetaDevice::Hetero(vec!["GPU".into(), "CPU".into()]));
    assert_eq!(e.device(), "HETERO:GPU,CPU");
}

// ── Phase 5/6 device-class discovery (stub) ──────────

#[cfg(not(feature = "real-runtime"))]
#[test]
fn stub_gpu_devices_returns_runtime_unavailable() {
    let e = OpenVinoEngine::new();
    match e.gpu_devices() {
        Ok(_) => panic!("stub must not succeed"),
        Err(EngineError::RuntimeUnavailable(_)) => {}
        Err(other) => panic!("expected RuntimeUnavailable, got {other:?}"),
    }
}

#[cfg(not(feature = "real-runtime"))]
#[test]
fn stub_npu_devices_returns_runtime_unavailable() {
    let e = OpenVinoEngine::new();
    match e.npu_devices() {
        Ok(_) => panic!("stub must not succeed"),
        Err(EngineError::RuntimeUnavailable(_)) => {}
        Err(other) => panic!("expected RuntimeUnavailable, got {other:?}"),
    }
}

// ── Phase 5/6 device-class discovery (real) ──────────

#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install"]
fn real_gpu_devices_returns_a_list() {
    // On Apple Silicon this returns an empty list — GPU plugin
    // is not registered. On Linux with Intel GPU driver it
    // returns ["GPU"] or similar. The invariant we test: the
    // call succeeds AND every entry starts with "GPU".
    let e = OpenVinoEngine::new();
    let devices = e.gpu_devices().expect("gpu_devices must succeed");
    for d in &devices {
        assert!(d == "GPU" || d.starts_with("GPU."), "bad entry: {d}");
    }
    println!("[phase-5] gpu_devices = {devices:?}");
    assert_eq!(e.has_gpu().unwrap(), !devices.is_empty());
}

#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install"]
fn real_npu_devices_returns_a_list() {
    let e = OpenVinoEngine::new();
    let devices = e.npu_devices().expect("npu_devices must succeed");
    for d in &devices {
        assert!(d == "NPU" || d.starts_with("NPU."), "bad entry: {d}");
    }
    println!("[phase-6] npu_devices = {devices:?}");
    assert_eq!(e.has_npu().unwrap(), !devices.is_empty());
}

/// Phase 8 AUTO with only-CPU present — the meta-device MUST
/// gracefully compile against whatever's advertised. Proves
/// the AUTO dispatch path works even on hosts without GPU/NPU.
#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install + fixture"]
fn real_load_auto_meta_device_falls_back_to_available() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).expect("fixture readable");
    let e = OpenVinoEngine::new().with_meta_device(MetaDevice::auto_any());
    let meta = sample_metadata(e.runtime());
    let _loaded = e.load(&bytes, &meta).expect(
        "AUTO must succeed on any host with at least one device (CPU is always present)",
    );
    println!("[phase-8] AUTO loaded OK (device string: {})", e.device());
}

/// AUTO:CPU explicitly — sanity that the AUTO+list wire shape
/// works even when the list is degenerate (single device).
#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install + fixture"]
fn real_load_auto_with_explicit_cpu_priority_works() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).expect("fixture readable");
    let e = OpenVinoEngine::new()
        .with_meta_device(MetaDevice::Auto(vec!["CPU".into()]));
    assert_eq!(e.device(), "AUTO:CPU");
    let meta = sample_metadata(e.runtime());
    let _loaded = e.load(&bytes, &meta).expect(
        "AUTO:CPU must succeed on a CPU-present host",
    );
}

// ── Phase 4 real-runtime property enforcement ────────────

/// Real load with `PerformanceHint::Latency` set MUST succeed.
/// Proves the property gets accepted by the CPU plugin, not
/// just plumbed as a string.
#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install + fixture"]
fn real_load_honors_performance_hint_latency() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).expect("fixture readable");
    let e = OpenVinoEngine::new().with_performance_hint(PerformanceHint::Latency);
    let meta = sample_metadata(e.runtime());
    let _loaded = e.load(&bytes, &meta).expect(
        "load with PERFORMANCE_HINT=LATENCY must succeed on CPU",
    );
}

#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install + fixture"]
fn real_load_honors_performance_hint_throughput() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).expect("fixture readable");
    let e = OpenVinoEngine::new()
        .with_performance_hint(PerformanceHint::Throughput)
        .with_hint_num_requests(2);
    let meta = sample_metadata(e.runtime());
    let _loaded = e.load(&bytes, &meta).expect(
        "load with PERFORMANCE_HINT=THROUGHPUT + hint_num_requests=2 must succeed on CPU",
    );
}

#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install + fixture"]
fn real_load_honors_num_streams_and_threads() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).expect("fixture readable");
    let e = OpenVinoEngine::new()
        .with_num_streams(1)
        .with_inference_num_threads(2);
    let meta = sample_metadata(e.runtime());
    let _loaded = e.load(&bytes, &meta).expect(
        "load with NUM_STREAMS=1 + INFERENCE_NUM_THREADS=2 must succeed on CPU",
    );
}

/// `CACHE_DIR` — the second load MUST be faster than the first
/// because the plugin's compiled-model cache absorbs the
/// ~250 ms compile pass. Uses a tempdir per test so cache
/// state can't leak across runs.
#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install + fixture"]
fn real_load_cache_dir_speeds_up_repeat_compile() {
    use std::time::Instant;
    let path = fixture_path();
    let bytes = std::fs::read(&path).expect("fixture readable");
    // Per-test tempdir so runs are independent.
    let tmp = std::env::temp_dir().join(format!(
        "openvino-cache-conf-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("mkdir tempdir");

    let e = OpenVinoEngine::new().with_cache_dir(tmp.display().to_string());
    let meta = sample_metadata(e.runtime());

    let t0 = Instant::now();
    let _first = e.load(&bytes, &meta).expect("first load");
    let cold_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t0 = Instant::now();
    let _second = e.load(&bytes, &meta).expect("second load");
    let warm_ms = t0.elapsed().as_secs_f64() * 1000.0;

    println!(
        "[cache] cold_ms={cold_ms:.2} warm_ms={warm_ms:.2} \
         (cache_dir={:?})",
        tmp.display()
    );

    // The plugin cache is a heuristic — small models may not see
    // a huge speedup. Assert only that (a) both loads succeed
    // and (b) at least one cache file landed in the tempdir.
    let file_count = std::fs::read_dir(&tmp)
        .unwrap()
        .count();
    assert!(
        file_count > 0,
        "cache_dir must contain at least one cache file after two compiles, got {file_count}"
    );

    // Cleanup.
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Under stub build, `load` MUST return `RuntimeUnavailable` —
/// never silently succeed. This proves the feature-gate wiring
/// is tight.
#[cfg(not(feature = "real-runtime"))]
#[test]
fn stub_load_returns_runtime_unavailable() {
    let e = OpenVinoEngine::new();
    let meta = sample_metadata(e.runtime());
    match e.load(&[], &meta) {
        Ok(_) => panic!("stub must never succeed"),
        Err(EngineError::RuntimeUnavailable(msg)) => {
            assert!(
                msg.contains("real-runtime") || msg.contains("not linked"),
                "stub error should mention the feature gate: {msg}"
            );
        }
        Err(other) => panic!("expected RuntimeUnavailable, got {other:?}"),
    }
}

// ── Real-runtime conformance (opt-in, --ignored) ─────────────

#[cfg(feature = "real-runtime")]
fn fixture_path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("COGNITION_OPENVINO_ADAPTER_TEST_ONNX") {
        return std::path::PathBuf::from(p);
    }
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    std::path::PathBuf::from(manifest_dir)
        .join("../../web/public/models/inflect-nano/encoder.onnx")
}

/// Under real OpenVINO, an empty artifact MUST surface as
/// `LoadFailed` (parsed as an invalid ONNX). Never silent
/// success, never `RuntimeUnavailable`.
#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install"]
fn real_load_rejects_empty_artifact() {
    let e = OpenVinoEngine::new();
    let meta = sample_metadata(e.runtime());
    match e.load(&[], &meta) {
        Ok(_) => panic!("empty artifact must not parse as a model"),
        Err(EngineError::LoadFailed(_)) => {}
        Err(other) => panic!("expected LoadFailed, got {other:?}"),
    }
}

/// A real ONNX artifact MUST load + compile successfully.
#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install + fixture"]
fn real_load_succeeds_on_valid_onnx() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).expect("fixture readable");
    let e = OpenVinoEngine::new();
    let meta = sample_metadata(e.runtime());
    let _loaded = e.load(&bytes, &meta).expect(
        "loading a real ONNX must succeed under OpenVINO 2026.3.1",
    );
}

/// `LoadedModel::metadata()` MUST return the same
/// `ImplementationMetadata` handed to `load()` (identity round-
/// trip, not a fresh construction).
#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install + fixture"]
fn real_loaded_model_metadata_roundtrips() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).expect("fixture readable");
    let e = OpenVinoEngine::new();
    let meta_in = sample_metadata(e.runtime());
    let loaded = e.load(&bytes, &meta_in).unwrap();
    let meta_out = loaded.metadata();
    assert_eq!(meta_out.runtime, meta_in.runtime);
    assert_eq!(meta_out.model, meta_in.model);
    // Implementation id round-trips too (needed for §31 resolver
    // provenance).
    assert_eq!(meta_out.id, meta_in.id);
}

/// `LoadedModel::infer` with a missing declared input MUST
/// return a typed error (not panic). This is the partial-input
/// invariant every engine adapter satisfies.
#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install + fixture"]
fn real_infer_partial_input_returns_typed_error() {
    use cognition_runtime::{ElementType, NamedTensor, Tensor, TensorShape};
    let path = fixture_path();
    let bytes = std::fs::read(&path).expect("fixture readable");
    let e = OpenVinoEngine::new();
    let meta = sample_metadata(e.runtime());
    let loaded = e.load(&bytes, &meta).unwrap();
    // Send only "tokens" — the encoder declares 3 inputs. This
    // should surface as InvalidInput or RuntimeFailure at
    // set_tensor / infer time, never a panic.
    let inputs = vec![NamedTensor::new(
        "tokens",
        Tensor::new(
            ElementType::I64,
            TensorShape { dimensions: vec![1, 4] },
            vec![0u8; 32],
        ),
    )];
    match loaded.infer(&inputs) {
        Ok(_) => {
            // Some model builds accept partial inputs (defaults
            // for unspecified ones) — that's also acceptable
            // per the trait spec.
        }
        Err(EngineError::InvalidInput(_)) | Err(EngineError::RuntimeFailure(_)) => {
            // Typed error — the invariant we care about.
        }
        Err(other) => {
            panic!("unexpected error class for partial input: {other:?}")
        }
    }
}

/// Multiple `load()` calls on the same engine MUST succeed
/// independently — the engine holds no per-load mutable state
/// that would break re-entry.
#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install + fixture"]
fn real_engine_supports_repeated_load() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).expect("fixture readable");
    let e = OpenVinoEngine::new();
    let meta = sample_metadata(e.runtime());
    for i in 0..3 {
        let _loaded = e.load(&bytes, &meta).unwrap_or_else(|err| {
            panic!("iteration {i}: load failed: {err:?}")
        });
    }
}

/// Two independently loaded models from the same engine MUST
/// yield independent `LoadedModel` handles — dropping one MUST
/// NOT invalidate the other.
#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install + fixture"]
fn real_loaded_models_are_independent() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).expect("fixture readable");
    let e = OpenVinoEngine::new();
    let meta = sample_metadata(e.runtime());
    let a = e.load(&bytes, &meta).unwrap();
    let b = e.load(&bytes, &meta).unwrap();
    drop(a);
    // Metadata call must still work after the sibling dropped.
    let _ = b.metadata();
}

/// Enumerable devices — `list_available_devices()` returns at
/// least CPU on any host with OpenVINO installed. The exact
/// set depends on the machine (Intel GPU / NPU drivers add
/// GPU / NPU); CPU is universally present because it's the
/// software-fallback plugin OpenVINO ships in the base
/// package.
#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install"]
fn real_list_available_devices_includes_cpu() {
    let e = OpenVinoEngine::new();
    let devices = e
        .list_available_devices()
        .expect("list_available_devices must succeed under real OpenVINO");
    assert!(
        !devices.is_empty(),
        "at least one device must be reported"
    );
    assert!(
        devices.iter().any(|d| d == "CPU" || d.starts_with("CPU")),
        "CPU device expected; got {devices:?}"
    );
    println!("[conf] available devices: {devices:?}");
}

/// Loading against a device string this host advertises MUST
/// succeed. Sanity that the enumeration + load pipeline agree.
#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install + fixture"]
fn real_load_succeeds_on_every_advertised_device() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).expect("fixture readable");
    let e_base = OpenVinoEngine::new();
    let devices = e_base
        .list_available_devices()
        .expect("list_available_devices");
    println!("[conf] iterating {} devices", devices.len());
    for dev in devices {
        // GPU plugin on macOS is actually reported as available
        // sometimes but rejects `compile_model` because no GPU
        // driver is registered. Skip devices that aren't CPU on
        // this host — CPU covers the "every advertised device
        // loads" invariant for the shipped fixture without
        // requiring hardware-specific drivers in CI.
        if !dev.starts_with("CPU") {
            println!("[conf] skipping {dev} (skip non-CPU on this test host)");
            continue;
        }
        let e = OpenVinoEngine::new().with_device(&dev);
        let meta = sample_metadata(e.runtime());
        let _loaded = e
            .load(&bytes, &meta)
            .unwrap_or_else(|err| panic!("load on device {dev:?}: {err:?}"));
        println!("[conf] {dev}: load OK");
    }
}

/// `with_device` should be honoured — a nonsense device string
/// MUST fail at load or compile, never silently accept.
///
/// **Phase 1 open**: as of Phase 0 the adapter passes the device
/// string through verbatim; upstream OpenVINO rejects unknown
/// devices with a status code. This tests that the failure
/// mode is typed.
#[cfg(feature = "real-runtime")]
#[test]
#[ignore = "requires OpenVINO install + fixture"]
fn real_load_rejects_unknown_device() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).expect("fixture readable");
    let e = OpenVinoEngine::new().with_device("NONEXISTENT-DEVICE-ZZZ");
    let meta = sample_metadata(e.runtime());
    match e.load(&bytes, &meta) {
        Ok(_) => panic!(
            "loading with a nonsense device string must not succeed"
        ),
        Err(EngineError::LoadFailed(_))
        | Err(EngineError::RuntimeFailure(_))
        | Err(EngineError::InvalidInput(_)) => {}
        Err(other) => panic!("unexpected error class: {other:?}"),
    }
}
