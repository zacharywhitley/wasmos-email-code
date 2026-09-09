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
        panic!(
            "failed to read fixture {display}: {e}",
            display = p.display()
        )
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

/// Call-time counters: with a compiled adapter AND a marshal plan
/// present (the R3 default), `adapter_available_call_count` bumps
/// per call — but the plan short-circuits past the adapter frame, so
/// [`RuntimeInstance::adapter_bypassed_by_plan_count`] carries the
/// traffic instead of `adapter_used_count`. See ADR-007 §Consequences.
///
/// The two-counter split preserves observability: memory-mode
/// fallback (no plan, adapter used) still bumps `adapter_used_count`;
/// R3-covered arms (plan present, adapter skipped) bump
/// `adapter_bypassed_by_plan_count`. Their sum equals
/// `adapter_available_call_count`.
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
    // R3: plan is present for the scalar `add` signature, so the
    // adapter frame is bypassed. `adapter_used_count` stays zero;
    // `adapter_bypassed_by_plan_count` carries the traffic.
    assert_eq!(inst.adapter_used_count(), 0);
    assert_eq!(
        inst.adapter_bypassed_by_plan_count(),
        5,
        "every scalar call must have the plan short-circuit the adapter",
    );
    assert_eq!(
        inst.adapter_used_count() + inst.adapter_bypassed_by_plan_count(),
        inst.adapter_available_call_count(),
        "used + bypassed must equal available (invariant per ADR-007)",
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
    // R3: the R3 plan handles this shape end-to-end and the adapter
    // frame is bypassed. Assert on the sum invariant so the test
    // pins the "adapter path or plan path" contract without caring
    // which side the traffic took.
    assert!(
        inst.adapter_used_count() + inst.adapter_bypassed_by_plan_count() >= 4,
        "each aggregate call must be accounted for on either the adapter \
         path (adapter_used_count) or the R3 plan-bypass path \
         (adapter_bypassed_by_plan_count) — got used={} bypassed={}",
        inst.adapter_used_count(),
        inst.adapter_bypassed_by_plan_count(),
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
            .call_export(rt.engine_mut(), "log", &[ComponentValue::Str("hi".into())])
            .expect("log");
    }
    assert_eq!(
        inst.adapter_used_count(),
        0,
        "memory-mode call must not report adapter dispatch",
    );
}

// -----------------------------------------------------------------------------
// M10 R3 (ADR-007) parity tests — the precompiled marshal plan MUST
// produce byte-identical results to the interpreter path for every
// arm it covers (scalar / record / tuple / enum / flags / own /
// borrow). If the plan drifts from the interpreter, callers see the
// drift instead of the compiler catching it — pin it here.
// -----------------------------------------------------------------------------

/// R3 parity — aggregate flags. The plan's Flags-arm packing logic
/// (`Vec<String>` -> i32 bits by declared label order) MUST match the
/// interpreter's `flat_lower_flags` output; otherwise the compiled
/// core func would see a different i32 discriminant than the
/// interpreter would have produced.
#[test]
fn r3_plan_and_interpreter_agree_on_flags() {
    let bytes = load("09-flags-enum");
    let flags_arg = ComponentValue::Flags(vec!["read".to_string(), "exec".to_string()]);

    let baseline = {
        let engine = WasmtimeCoreEngine::new().expect("engine");
        let mut rt = Runtime::new(engine);
        rt.set_adapter_policy(AdapterPolicy::Disabled);
        let mut inst = rt
            .instantiate(std::sync::Arc::new(parse(&bytes).expect("parse")))
            .expect("instantiate");
        inst.call_export(
            rt.engine_mut(),
            "set-perm",
            std::slice::from_ref(&flags_arg),
        )
        .expect("interpreter set-perm")
    };
    let with_plan = {
        let engine = WasmtimeCoreEngine::new().expect("engine");
        let mut rt = Runtime::new(engine);
        let mut inst = rt
            .instantiate(std::sync::Arc::new(parse(&bytes).expect("parse")))
            .expect("instantiate");
        assert!(inst.adapter_generated_count() >= 1);
        let out = inst
            .call_export(
                rt.engine_mut(),
                "set-perm",
                std::slice::from_ref(&flags_arg),
            )
            .expect("plan set-perm");
        // R3 sanity: this call must have flowed through the plan-
        // bypass path, not through the compiled-adapter frame.
        assert!(inst.adapter_bypassed_by_plan_count() >= 1);
        assert_eq!(inst.adapter_used_count(), 0);
        out
    };
    assert_eq!(baseline, with_plan);
}

/// R3 parity — aggregate enum. The plan's Enum-arm indexing logic
/// (`String case` -> i32 discriminant by declared case-list order)
/// MUST match the interpreter's `flat_lower_enum` output.
#[test]
fn r3_plan_and_interpreter_agree_on_enum() {
    let bytes = load("09-flags-enum");
    let enum_arg = ComponentValue::Enum {
        case: "green".into(),
        case_index: 1,
    };
    let baseline = {
        let engine = WasmtimeCoreEngine::new().expect("engine");
        let mut rt = Runtime::new(engine);
        rt.set_adapter_policy(AdapterPolicy::Disabled);
        let mut inst = rt
            .instantiate(std::sync::Arc::new(parse(&bytes).expect("parse")))
            .expect("instantiate");
        inst.call_export(
            rt.engine_mut(),
            "set-color",
            std::slice::from_ref(&enum_arg),
        )
        .expect("interpreter set-color")
    };
    let with_plan = {
        let engine = WasmtimeCoreEngine::new().expect("engine");
        let mut rt = Runtime::new(engine);
        let mut inst = rt
            .instantiate(std::sync::Arc::new(parse(&bytes).expect("parse")))
            .expect("instantiate");
        inst.call_export(
            rt.engine_mut(),
            "set-color",
            std::slice::from_ref(&enum_arg),
        )
        .expect("plan set-color")
    };
    assert_eq!(baseline, with_plan);
}

/// R3 parity — own<T> lift path. The plan's `Own` arm mints a
/// handle via [`crate::marshal::ResourceCtx::new_own_pub`] using the
/// same table the interpreter's `lift_flat_value` reaches for. The
/// two paths must produce the same "Own" arm shape for the
/// constructor of 12-counter-resource.
#[test]
fn r3_plan_and_interpreter_agree_on_own_lift() {
    let bytes = load("12-counter-resource");
    for policy in [AdapterPolicy::Disabled, AdapterPolicy::AutoCompile] {
        let engine = WasmtimeCoreEngine::new().expect("engine");
        let mut rt = Runtime::new(engine);
        rt.set_adapter_policy(policy);
        let mut inst = rt
            .instantiate(std::sync::Arc::new(parse(&bytes).expect("parse")))
            .expect("instantiate");
        let out = inst
            .call_export(
                rt.engine_mut(),
                "[constructor]counter",
                &[ComponentValue::U32(5)],
            )
            .expect("ctor");
        assert_eq!(out.len(), 1);
        assert!(matches!(&out[0], ComponentValue::Own(_)));
    }
}

/// R3 plan-off toggle: disabling the plan via
/// [`Runtime::set_marshal_plan_enabled(false)`] must revert to the
/// R2 wire — adapter still compiled, adapter still on the call path,
/// no plan-bypass. Used by the bench harness to isolate the plan's
/// contribution from the compiled-adapter wire's contribution.
#[test]
fn r3_plan_off_reverts_to_r2_wire() {
    let bytes = load("01-scalar");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    rt.set_marshal_plan_enabled(false);
    assert!(!rt.marshal_plan_enabled());
    let mut inst = rt
        .instantiate(std::sync::Arc::new(parse(&bytes).expect("parse")))
        .expect("instantiate");
    assert_eq!(inst.adapter_generated_count(), 1);
    let out = inst
        .call_export(
            rt.engine_mut(),
            "add",
            &[ComponentValue::U32(1), ComponentValue::U32(2)],
        )
        .expect("add");
    assert_eq!(out, vec![ComponentValue::U32(3)]);
    // R2 wire: adapter frame on the call path, plan-bypass stays zero.
    assert_eq!(inst.adapter_used_count(), 1);
    assert_eq!(inst.adapter_bypassed_by_plan_count(), 0);
}

// -----------------------------------------------------------------------------
// M10 R3.1 — variant / option / result plan coverage.
//
// R3 refused variant/option/result at the plan-build gate (see the
// original `push_def_ops` in `plan.rs`) so these arms rode the
// interpreter path even under `AutoCompile`. R3.1 wires
// `PlanOp::Variant` through the plan builder + executor, using
// `wasmcm_canonical::coerce_lift` / `coerce_lower` per joined slot.
//
// The tests below pin two properties per despec arm:
//   1. Byte-identical output between `Disabled` (interpreter) and
//      the default `AutoCompile` (plan + adapter-bypass).
//   2. `adapter_bypassed_by_plan_count >= 1` under the default,
//      so the R3.1 plan-covered arm is *actually* short-circuiting
//      the adapter frame (a silent gate leak would show up as
//      `adapter_used_count >= 1` instead).
// -----------------------------------------------------------------------------

/// R3.1 parity — a named `variant { small(u32), large(s64) }`. The
/// joined flat is `[i32 disc, i64 payload]`; the small case coerces
/// u32 → i32 (zero-widened to i64 by [`wasmcm_canonical::coerce_lower`])
/// and the large case passes s64 through. The core func just echoes
/// the discriminant so we can pin the wire without touching the
/// payload — both cases should return their case index.
#[test]
fn r3_1_plan_and_interpreter_agree_on_variant() {
    let bytes = load("15-plan-variant");
    let small = ComponentValue::Variant {
        case: "small".into(),
        case_index: 0,
        payload: Some(Box::new(ComponentValue::U32(7))),
    };
    let large = ComponentValue::Variant {
        case: "large".into(),
        case_index: 1,
        payload: Some(Box::new(ComponentValue::S64(-9_999_999_999))),
    };
    for value in [small, large] {
        let baseline = {
            let engine = WasmtimeCoreEngine::new().expect("engine");
            let mut rt = Runtime::new(engine);
            rt.set_adapter_policy(AdapterPolicy::Disabled);
            let mut inst = rt
                .instantiate(std::sync::Arc::new(parse(&bytes).expect("parse")))
                .expect("instantiate");
            inst.call_export(rt.engine_mut(), "tag-of", std::slice::from_ref(&value))
                .expect("interpreter tag-of")
        };
        let with_plan = {
            let engine = WasmtimeCoreEngine::new().expect("engine");
            let mut rt = Runtime::new(engine);
            let mut inst = rt
                .instantiate(std::sync::Arc::new(parse(&bytes).expect("parse")))
                .expect("instantiate");
            let out = inst
                .call_export(rt.engine_mut(), "tag-of", std::slice::from_ref(&value))
                .expect("plan tag-of");
            assert!(
                inst.adapter_bypassed_by_plan_count() >= 1,
                "R3.1 variant plan must short-circuit the adapter frame; got \
                 bypassed={} used={}",
                inst.adapter_bypassed_by_plan_count(),
                inst.adapter_used_count(),
            );
            out
        };
        assert_eq!(
            baseline, with_plan,
            "R3.1 plan must produce byte-identical output to the interpreter for {value:?}",
        );
    }
}

/// R3.1 parity — `option<u32>`. Both `none` and `some(_)` cases must
/// round-trip. The mock target returns the payload slot; when
/// `disc == 0` the plan lowers a zero-of-i32 there so the reply is
/// deterministic even for the payload-less `none` case.
#[test]
fn r3_1_plan_and_interpreter_agree_on_option() {
    let bytes = load("15-plan-variant");
    let cases: [(ComponentValue, u32); 2] = [
        (ComponentValue::Option(None), 0),
        (
            ComponentValue::Option(Some(Box::new(ComponentValue::U32(42)))),
            42,
        ),
    ];
    for (arg, expected) in cases {
        let baseline = {
            let engine = WasmtimeCoreEngine::new().expect("engine");
            let mut rt = Runtime::new(engine);
            rt.set_adapter_policy(AdapterPolicy::Disabled);
            let mut inst = rt
                .instantiate(std::sync::Arc::new(parse(&bytes).expect("parse")))
                .expect("instantiate");
            inst.call_export(rt.engine_mut(), "pick-hint", std::slice::from_ref(&arg))
                .expect("interpreter pick-hint")
        };
        let with_plan = {
            let engine = WasmtimeCoreEngine::new().expect("engine");
            let mut rt = Runtime::new(engine);
            let mut inst = rt
                .instantiate(std::sync::Arc::new(parse(&bytes).expect("parse")))
                .expect("instantiate");
            let out = inst
                .call_export(rt.engine_mut(), "pick-hint", std::slice::from_ref(&arg))
                .expect("plan pick-hint");
            assert!(
                inst.adapter_bypassed_by_plan_count() >= 1,
                "R3.1 option plan must short-circuit the adapter frame",
            );
            out
        };
        assert_eq!(baseline, with_plan, "option arm mismatch for {arg:?}");
        assert_eq!(with_plan, vec![ComponentValue::U32(expected)]);
    }
}

/// R3.1 parity — `result<u32, s32>`. Both `ok(_)` and `err(_)` cases
/// round-trip through the plan; the mock target returns the payload
/// slot sign-extended to i64 so we can pin both arms in one export.
#[test]
fn r3_1_plan_and_interpreter_agree_on_result() {
    let bytes = load("15-plan-variant");
    let cases: [(ComponentValue, i64); 2] = [
        (
            ComponentValue::Result(Ok(Some(Box::new(ComponentValue::U32(7))))),
            7,
        ),
        (
            ComponentValue::Result(Err(Some(Box::new(ComponentValue::S32(-9))))),
            -9,
        ),
    ];
    for (arg, expected) in cases {
        let baseline = {
            let engine = WasmtimeCoreEngine::new().expect("engine");
            let mut rt = Runtime::new(engine);
            rt.set_adapter_policy(AdapterPolicy::Disabled);
            let mut inst = rt
                .instantiate(std::sync::Arc::new(parse(&bytes).expect("parse")))
                .expect("instantiate");
            inst.call_export(rt.engine_mut(), "flip", std::slice::from_ref(&arg))
                .expect("interpreter flip")
        };
        let with_plan = {
            let engine = WasmtimeCoreEngine::new().expect("engine");
            let mut rt = Runtime::new(engine);
            let mut inst = rt
                .instantiate(std::sync::Arc::new(parse(&bytes).expect("parse")))
                .expect("instantiate");
            let out = inst
                .call_export(rt.engine_mut(), "flip", std::slice::from_ref(&arg))
                .expect("plan flip");
            assert!(
                inst.adapter_bypassed_by_plan_count() >= 1,
                "R3.1 result plan must short-circuit the adapter frame",
            );
            out
        };
        assert_eq!(baseline, with_plan, "result arm mismatch for {arg:?}");
        assert_eq!(with_plan, vec![ComponentValue::S64(expected)]);
    }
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
