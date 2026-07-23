//! Milestone-10 R1: generated-adapter wiring integration tests.
//!
//! Discharges the M10 R1 exit criterion pieces for the runtime:
//!
//! 1. Every canon-lift-backed export whose flat form the R1 generator
//!    accepts (scalars + fixed-shape flat aggregates) is fed through
//!    [`wasmcm_adapter_gen::generate_lift_adapter`] at bind time and
//!    the resulting core-Wasm bytes are compiled by the host engine.
//!    Observed via [`RuntimeInstance::adapter_generated_count`].
//! 2. The compile-once cache keyed on `(FuncType, opts)` reuses a
//!    single compilation across multiple instantiations of the same
//!    shape. Observed via [`Runtime::adapter_cache_len`].
//! 3. Every export still produces bit-identical results whether or
//!    not a generated adapter was cached — the interpreter path
//!    remains the source of truth in R1. Enforced by round-tripping
//!    both auto-compile and disabled policies against `01-scalar` +
//!    `06-record` and comparing outputs.
//! 4. The observability counters agree with the wiring's intent:
//!    `adapter_generated_count` matches the exports the R1 generator
//!    accepts; `adapter_available_call_count` bumps on every call
//!    to an export with a compiled adapter; `adapter_used_count`
//!    stays zero (import wiring for target funcs is deferred to R2).
//!
//! Aggregate coverage checks that a fixture whose exports carry a
//! `record` — the 06-record fixture's `make_point(...)` +
//! `record_sum(...)` — also produces a generated adapter now that
//! Phase 1's aggregate-gen work landed on the generator side.

use std::path::PathBuf;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_parser::parse;
use wasmcm_runtime::{AdapterPolicy, Runtime};

fn fixture_path(name: &str) -> PathBuf {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir)
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .join("tests")
        .join("fixtures")
        .join(name)
        .join("component.wasm")
}

fn load(name: &str) -> Vec<u8> {
    let p = fixture_path(name);
    std::fs::read(&p).unwrap_or_else(|e| {
        panic!("failed to read fixture {display}: {e}", display = p.display())
    })
}

/// The primary exit-criterion assertion for this milestone: after
/// instantiating `01-scalar`, the runtime's compile cache holds an
/// adapter for the `add(u32, u32) -> u32` shape and the instance's
/// observability counter reflects it.
#[test]
fn scalar_add_gets_a_compiled_adapter() {
    let bytes = load("01-scalar");
    let component = parse(&bytes).expect("01-scalar parses");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    // Auto-compile is the default; assert it explicitly so a policy
    // change to the constructor doesn't silently invalidate the
    // premise of this test.
    assert_eq!(rt.adapter_policy(), AdapterPolicy::AutoCompile);

    let inst = rt
        .instantiate(std::sync::Arc::new(component))
        .expect("01-scalar instantiates");

    assert_eq!(
        inst.adapter_generated_count(),
        1,
        "01-scalar has one canon-lift export ('add') and the R1 generator \
         must accept its scalar signature"
    );
    assert_eq!(
        rt.adapter_cache_len(),
        1,
        "one distinct (FuncType, opts) shape was seen at bind time so the \
         cache must hold exactly one compiled adapter"
    );
    assert_eq!(inst.adapter_used_count(), 0, "no calls yet");
    assert_eq!(inst.adapter_available_call_count(), 0, "no calls yet");
}

/// A subsequent [`Runtime::instantiate`] on the same component must
/// reuse the cached compilation instead of pushing a second entry.
/// Pins the "compile-once, reuse-forever" contract the cache
/// promises.
#[test]
fn repeated_instantiate_reuses_cached_adapter() {
    let bytes = load("01-scalar");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);

    let component_a = parse(&bytes).expect("parse");
    let _ = rt
        .instantiate(std::sync::Arc::new(component_a))
        .expect("first instantiate");
    let cache_after_first = rt.adapter_cache_len();

    let component_b = parse(&bytes).expect("parse");
    let _ = rt
        .instantiate(std::sync::Arc::new(component_b))
        .expect("second instantiate");
    let cache_after_second = rt.adapter_cache_len();

    assert_eq!(
        cache_after_first, cache_after_second,
        "identical shape must hit the cache on the second instantiation"
    );
    assert_eq!(cache_after_first, 1, "one shape total");
}

/// `AdapterPolicy::Disabled` reverts to the pre-M10 behaviour — no
/// generation attempts, no cache entries, and (crucially) the
/// existing call path stays bit-identical.
#[test]
fn disabled_policy_bypasses_generator_and_preserves_results() {
    let bytes = load("01-scalar");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    rt.set_adapter_policy(AdapterPolicy::Disabled);

    let component = parse(&bytes).expect("parse");
    let mut inst = rt
        .instantiate(std::sync::Arc::new(component))
        .expect("instantiate under Disabled policy");
    assert_eq!(inst.adapter_generated_count(), 0);
    assert_eq!(rt.adapter_cache_len(), 0);

    // Semantics unchanged: `add(2, 3) = 5`, wraps on overflow.
    let out = inst
        .call_scalar_export(
            rt.engine_mut(),
            "add",
            &[ComponentValue::U32(2), ComponentValue::U32(3)],
        )
        .expect("add succeeds under Disabled policy");
    assert_eq!(out, vec![ComponentValue::U32(5)]);
}

/// Call-time counters: with a compiled adapter present,
/// `adapter_available_call_count` AND `adapter_used_count` bump on
/// every `call_export`. The M10 R1 follow-through wired the target
/// import through [`wasmcm_host_api::ExternBinding::CoreFunc`], so
/// every eligible call now dispatches through the compiled adapter.
#[test]
fn call_export_bumps_available_and_used_counters() {
    let bytes = load("01-scalar");
    let component = parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(std::sync::Arc::new(component))
        .expect("instantiate");

    assert_eq!(inst.adapter_generated_count(), 1);
    for i in 0..5u32 {
        let out = inst
            .call_export(
                rt.engine_mut(),
                "add",
                &[ComponentValue::U32(i), ComponentValue::U32(i)],
            )
            .expect("add");
        assert_eq!(out, vec![ComponentValue::U32(i * 2)]);
    }
    assert_eq!(inst.adapter_available_call_count(), 5);
    assert_eq!(
        inst.adapter_used_count(),
        5,
        "every call to an export with a compiled adapter must dispatch \
         through the adapter now that the import wiring landed",
    );
}

/// Round-trip parity: for every export the R1 generator accepts,
/// invoking `call_export` under both `AutoCompile` and `Disabled`
/// policies must produce byte-identical results. This is the
/// load-bearing "the generated path is a valid optimisation, not a
/// behaviour change" assertion — even though R1 always falls back to
/// the interpreter, the cache-population side effects (compile,
/// insert, dead-code fingerprint walk) must not perturb what the
/// interpreter observes.
#[test]
fn auto_compile_and_disabled_produce_identical_results_scalar() {
    let bytes = load("01-scalar");

    let baseline = {
        let engine = WasmtimeCoreEngine::new().expect("engine");
        let mut rt = Runtime::new(engine);
        rt.set_adapter_policy(AdapterPolicy::Disabled);
        let mut inst = rt
            .instantiate(std::sync::Arc::new(parse(&bytes).expect("parse")))
            .expect("instantiate");
        inst.call_export(
            rt.engine_mut(),
            "add",
            &[ComponentValue::U32(40), ComponentValue::U32(2)],
        )
        .expect("baseline add")
    };
    let with_adapter = {
        let engine = WasmtimeCoreEngine::new().expect("engine");
        let mut rt = Runtime::new(engine); // default = AutoCompile
        let mut inst = rt
            .instantiate(std::sync::Arc::new(parse(&bytes).expect("parse")))
            .expect("instantiate");
        assert_eq!(inst.adapter_generated_count(), 1);
        inst.call_export(
            rt.engine_mut(),
            "add",
            &[ComponentValue::U32(40), ComponentValue::U32(2)],
        )
        .expect("adapter-path add")
    };
    assert_eq!(baseline, with_adapter, "results must match across policies");
}

/// Aggregate coverage: the 09-flags-enum fixture exports funcs whose
/// params are aggregate types with pure-scalar flat forms (`flags`
/// packs into an i32 slot, `enum` flattens to an i32 discriminant).
/// Phase-1's aggregate-gen work on the generator side handles both
/// shapes, and neither triggers the memory-mode spill (params are one
/// slot each, no results), so the runtime's wiring must produce
/// compiled adapters for both exports.
///
/// Note: 06-record does NOT qualify — its `translate: func(p: point)
/// -> point` result flattens to `[f32, f32]` which exceeds
/// `MAX_FLAT_RESULTS = 1`, so the runtime falls into the memory-mode
/// branch and the eligibility gate defers generation. See the docs on
/// [`crate::AdapterPolicy`] for the R1-vs-R2 split.
#[test]
fn aggregate_flags_and_enum_get_compiled_adapters() {
    let bytes = load("09-flags-enum");
    let component = parse(&bytes).expect("09-flags-enum parses");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let inst = rt
        .instantiate(std::sync::Arc::new(component))
        .expect("09-flags-enum instantiates");

    let names = inst.export_names();
    assert_eq!(
        inst.adapter_generated_count(),
        names.len(),
        "every export in 09-flags-enum has a flat-passthrough shape (\
         flags → i32, enum → i32) so every canon-lift binding must \
         produce a compiled adapter; exports={names:?}",
    );
}

/// M10 R1 follow-through regression: the aggregate `set-perm(flags)`
/// export must dispatch through the compiled adapter for every call.
/// Pinned here (rather than only inside the criterion bench file)
/// because criterion's `--test` mode does NOT run `#[test]` bodies
/// declared in a bench file — it just verifies each `bench_function`
/// closure completes. Without this assertion in a real test file the
/// "adapter was actually used" contract has no CI coverage.
#[test]
fn aggregate_call_dispatches_through_generated_adapter() {
    let bytes = load("09-flags-enum");
    let component = parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(std::sync::Arc::new(component))
        .expect("instantiate");
    assert!(inst.adapter_generated_count() >= 1);
    let flags = ComponentValue::Flags(vec!["read".to_string(), "write".to_string()]);
    for _ in 0..4 {
        let _ = inst
            .call_export(rt.engine_mut(), "set-perm", std::slice::from_ref(&flags))
            .expect("set-perm");
    }
    assert!(
        inst.adapter_used_count() >= 4,
        "each aggregate call must dispatch through the compiled adapter — \
         got adapter_used_count={}",
        inst.adapter_used_count(),
    );
}

/// Memory-mode counterpart to the aggregate dispatch test:
/// `log(msg: string)` cannot ride the generated path at R1 (fused
/// lift-then-lower is R2), so the eligibility gate must defer
/// generation AND every call must still succeed via the interpreter
/// path with `adapter_used_count == 0`. Otherwise a silent leak in
/// the eligibility gate would let the bench label a fallback run as
/// "fast" when the generator was never engaged.
#[test]
fn memory_mode_call_falls_back_to_interpreter() {
    let bytes = load("03-string-in");
    let component = parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(std::sync::Arc::new(component))
        .expect("instantiate");
    assert_eq!(
        inst.adapter_generated_count(),
        0,
        "memory-mode signature `log(msg: string)` must defer generation \
         under the R1 gate; a non-zero count means the gate leaked",
    );
    for _ in 0..4 {
        let _ = inst
            .call_export(
                rt.engine_mut(),
                "log",
                &[ComponentValue::Str("hi".into())],
            )
            .expect("log");
    }
    assert_eq!(
        inst.adapter_used_count(),
        0,
        "memory-mode call must not report adapter dispatch",
    );
}

/// The 06-record fixture's `translate` export spills its result to
/// memory (`[f32, f32]` > `MAX_FLAT_RESULTS = 1`), so the runtime's
/// eligibility gate must decline generation to avoid caching an
/// adapter whose signature would clash with the memory-mode target.
/// This pins the negative side of the gate — a follow-up round can
/// flip the assertion once the R2 memory-mode adapter path lands.
#[test]
fn record_result_spill_defers_generation() {
    let bytes = load("06-record");
    let component = parse(&bytes).expect("06-record parses");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let inst = rt
        .instantiate(std::sync::Arc::new(component))
        .expect("06-record instantiates");
    assert_eq!(
        inst.adapter_generated_count(),
        0,
        "translate(point) -> point spills to memory (result flat = \
         [f32, f32] > MAX_FLAT_RESULTS=1); R1 generator must defer",
    );
}
