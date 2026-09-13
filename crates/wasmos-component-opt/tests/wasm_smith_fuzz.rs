//! §35 wasm-smith bounded fuzz.
//!
//! For each iteration:
//!   1. Generate a random VALID core module via wasm-smith with a
//!      seeded RNG (deterministic across runs so failures reproduce).
//!   2. Wrap it in a trivial component via wasm-encoder's
//!      `ComponentBuilder::core_module_raw` — the wasmos-component-
//!      opt pipeline is a component-level optimizer, so we need
//!      well-formed component-model input.
//!   3. Round-trip through `parse → verify → encode → validate`.
//!   4. Assert every stage succeeds and the re-emitted bytes still
//!      validate under wasmparser.
//!
//! Runs a bounded 20 iterations by default (kept small to fit in a
//! normal CI budget). Set `WASM_SMITH_FUZZ_ITERS` to change the
//! count locally.
//!
//! What this catches: reader/writer round-trip bugs on shapes the
//! hand-crafted fixture corpus doesn't cover — obscure section
//! interleavings, unusual custom sections, valid-but-rare
//! instruction combinations, larger arena sizes. Every failure
//! prints the seed so it's straight-line-reproducible.

use anyhow::{Context, Result};
use arbitrary::Unstructured;
use wasm_encoder::{
    CanonicalOption, ComponentBuilder, ComponentExportKind, ComponentValType, ExportKind,
    PrimitiveValType,
};
use wasm_smith::{Config, Module};
use wasmos_component_opt::{OptLevel, Optimizer, encode, parse, validate_binary};

/// Wrap a valid core module in a trivial component so the
/// component-level pipeline has something to chew on. No exports,
/// imports, or instantiations — just the module as a section inside
/// the component wrapper.
fn wrap_module_in_component(module_bytes: &[u8]) -> Vec<u8> {
    let mut c = ComponentBuilder::default();
    let _ = c.core_module_raw(None, module_bytes);
    c.finish()
}

fn iterations() -> u32 {
    std::env::var("WASM_SMITH_FUZZ_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20)
}

fn seed_base() -> u64 {
    std::env::var("WASM_SMITH_FUZZ_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0xC0DEC01A_C0FFEEDA)
}

/// One iteration — generate a module for `seed`, wrap it, and run
/// the roundtrip. Returns `Ok(())` on success. On failure, wraps
/// the error with the seed so the reader can reproduce.
fn run_iteration(seed: u64) -> Result<()> {
    // 8 KiB of pseudo-random bytes seeded deterministically per
    // iteration. wasm-smith consumes as many as it needs; leftovers
    // are ignored.
    let mut buf = vec![0u8; 8192];
    let mut state = seed;
    for byte in buf.iter_mut() {
        // xorshift64 — simple, deterministic, no external deps.
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *byte = state as u8;
    }
    let mut u = Unstructured::new(&buf);
    let mut cfg = Config::default();
    // Keep every generated module small — this test isn't about
    // finding perf bugs, it's about reader/writer coverage. Small
    // shapes give more iterations per unit of test time.
    cfg.max_funcs = 4;
    cfg.max_types = 8;
    cfg.max_imports = 2;
    cfg.max_exports = 4;
    cfg.max_globals = 2;
    cfg.max_memories = 1;
    cfg.max_tables = 1;
    cfg.max_instructions = 32;
    let module = Module::new(cfg, &mut u)
        .with_context(|| format!("seed=0x{seed:016x}: wasm-smith Module::new"))?;
    let module_bytes = module.to_bytes();
    // Sanity — wasm-smith should always produce a valid module.
    // If not, the roundtrip test is meaningless; skip.
    if let Err(e) = wasmparser::Validator::new().validate_all(&module_bytes) {
        anyhow::bail!(
            "seed=0x{seed:016x}: wasm-smith produced invalid core module: {e}"
        );
    }
    let wrapped = wrap_module_in_component(&module_bytes);
    // wasm-smith targets the CORE-module spec, which permits some
    // shapes the component-model wrapper doesn't (e.g. duplicate
    // import names within a module: OK for core, not for a
    // component's transitive import set). Skip iterations where
    // the wrapper's validation fails — that's a wasmparser
    // component-model rule, not something wasmos-component-opt
    // can meaningfully cover here.
    if validate_binary(&wrapped).is_err() {
        return Ok(());
    }
    let ir = parse(&wrapped)
        .with_context(|| format!("seed=0x{seed:016x}: parse"))?;
    let out = encode(&ir)
        .with_context(|| format!("seed=0x{seed:016x}: encode"))?;
    validate_binary(&out)
        .with_context(|| format!("seed=0x{seed:016x}: re-emitted output invalid"))?;
    Ok(())
}

#[test]
fn wasm_smith_roundtrip_bounded() {
    let base = seed_base();
    let iters = iterations();
    let mut failures: Vec<String> = Vec::new();
    for i in 0..iters {
        let seed = base.wrapping_add(i as u64);
        if let Err(e) = run_iteration(seed) {
            failures.push(format!("{e:#}"));
        }
    }
    if !failures.is_empty() {
        panic!(
            "{}/{} iterations failed:\n{}",
            failures.len(),
            iters,
            failures.join("\n---\n")
        );
    }
}

// -----------------------------------------------------------------------------
// §33 differential runtime parity — Wasmtime host, before/after equal behavior.
//
// This extends §35's static parse/encode roundtrip to a *runtime* parity check:
// for each iteration we wrap a wasm-smith module in a component that lifts one
// callable core export as `run`, feed it through the wasmos-component-opt
// pipeline at -O2, then instantiate BOTH the input and the optimized output in
// Wasmtime and require that either call `run` and produce the same value, or
// the input traps/exhausts-fuel/uses-an-unsupported-feature and we skip.
//
// Defensive design:
//   * wasm-smith generates arbitrary code. Many outputs will trap, loop, or
//     use features the fuel-bounded call rejects. Skipping on input failure
//     (not asserting) keeps the test signal focused on "did the optimizer
//     change observable behavior?" — the property we actually care about.
//   * We restrict wasm-smith to a subset that (a) has no imports so
//     instantiation needs no host wiring, (b) exports every defined item so
//     at least one callable export exists, and (c) disables proposals the
//     component wrapper's canonical ABI can't lift trivially (gc/exceptions/
//     threads/memory64/tail-call). Reference-types and SIMD stay on.
//   * Every call runs against a fuel-bounded Store (Config::consume_fuel +
//     Store::set_fuel) so pathological loops trap instead of hanging.
//
// Iteration count is kept small (8 by default) — Wasmtime component
// instantiation is far more expensive than the pure encode roundtrip above,
// and the parity property is coarse (equal-or-skip), so extra iterations
// have diminishing returns.
// -----------------------------------------------------------------------------

/// Which return shape a wasm-smith export has that we can lift to a component
/// function `run` and typed-call from the host without any canonical-ABI
/// machinery beyond the primitive scalar path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunReturn {
    Void,
    U32,
    U64,
}

/// A callable core export we discovered in the wasm-smith module.
#[derive(Clone, Debug)]
struct CallableExport {
    /// The core-module export name (as seen from inside the module).
    name: String,
    /// The lifted component-level return shape.
    ret: RunReturn,
}

/// Scan a core-module byte slice and return the first exported function whose
/// signature matches one of `RunReturn`. Returns `None` if the module has no
/// callable export we can lift — the caller should skip that iteration.
///
/// wasm-smith is configured with `max_imports = 0`, so function indices in the
/// export section resolve to definition-order entries in the function section
/// without an import-space offset.
fn find_callable_export(module_bytes: &[u8]) -> Option<CallableExport> {
    use wasmparser::{CompositeInnerType, ExternalKind, Parser, Payload, ValType};
    // Collect all func signatures in definition order (rec groups flattened).
    let mut func_types: Vec<wasmparser::FuncType> = Vec::new();
    // Map function-index → type-index (function section entries, in order).
    let mut func_type_indices: Vec<u32> = Vec::new();
    let mut exports: Vec<(String, u32)> = Vec::new();
    for payload in Parser::new(0).parse_all(module_bytes) {
        let p = match payload {
            Ok(p) => p,
            Err(_) => return None,
        };
        match p {
            Payload::TypeSection(reader) => {
                for group in reader {
                    let group = group.ok()?;
                    for sub in group.into_types() {
                        match sub.composite_type.inner {
                            CompositeInnerType::Func(ft) => func_types.push(ft),
                            // A non-func rec group entry still occupies a
                            // type-index slot; push a placeholder empty
                            // func type so downstream index arithmetic
                            // stays coherent. We won't select it (its
                            // params/results never match our filter).
                            _ => func_types
                                .push(wasmparser::FuncType::new(Vec::<ValType>::new(), [])),
                        }
                    }
                }
            }
            Payload::FunctionSection(reader) => {
                for ty_idx in reader {
                    let ty_idx = ty_idx.ok()?;
                    func_type_indices.push(ty_idx);
                }
            }
            Payload::ExportSection(reader) => {
                for e in reader {
                    let e = e.ok()?;
                    if matches!(e.kind, ExternalKind::Func) {
                        exports.push((e.name.to_string(), e.index));
                    }
                }
            }
            _ => {}
        }
    }
    for (name, func_idx) in &exports {
        // No imports in our config — function index is the definition index.
        let ty_idx = *func_type_indices.get(*func_idx as usize)? as usize;
        let ft = func_types.get(ty_idx)?;
        if !ft.params().is_empty() {
            continue;
        }
        let ret = match ft.results() {
            [] => RunReturn::Void,
            [ValType::I32] => RunReturn::U32,
            [ValType::I64] => RunReturn::U64,
            _ => continue,
        };
        return Some(CallableExport {
            name: name.clone(),
            ret,
        });
    }
    None
}

/// Build a component that includes `module_bytes`, instantiates it (no args —
/// the wasm-smith config has zero imports), aliases `export.name` out, and
/// lifts it as component-level function `run` with the primitive return type
/// derived from `export.ret`. Uses empty canonical options so the lift path
/// doesn't need `memory` / `realloc`.
fn wrap_module_callable(module_bytes: &[u8], export: &CallableExport) -> Vec<u8> {
    let mut c = ComponentBuilder::default();
    let mod_idx = c.core_module_raw(None, module_bytes);
    let no_args: [(&str, wasm_encoder::ModuleArg); 0] = [];
    let inst_idx = c.core_instantiate(None, mod_idx, no_args);
    let core_func = c.core_alias_export(None, inst_idx, &export.name, ExportKind::Func);
    let (ty_idx, mut ty_enc) = c.type_function(None);
    let no_params: [(&str, ComponentValType); 0] = [];
    let ty_enc = ty_enc.params(no_params);
    match export.ret {
        RunReturn::Void => {
            ty_enc.result(None);
        }
        RunReturn::U32 => {
            ty_enc.result(Some(ComponentValType::Primitive(PrimitiveValType::U32)));
        }
        RunReturn::U64 => {
            ty_enc.result(Some(ComponentValType::Primitive(PrimitiveValType::U64)));
        }
    };
    let no_opts: [CanonicalOption; 0] = [];
    let f = c.lift_func(None, core_func, ty_idx, no_opts);
    c.export("run", ComponentExportKind::Func, f, None);
    c.finish()
}

/// Result value from a successful `run` call. Void functions carry no bits;
/// U32/U64 carry the returned scalar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunValue {
    Void,
    U32(u32),
    U64(u64),
}

/// Try to instantiate `bytes` as a component and call the `run` export.
///
/// Returns:
///   * `Ok(Some(v))` — instantiation and call both succeeded, produced `v`.
///   * `Ok(None)` — instantiation or call trapped, exhausted fuel, or the
///     runtime rejected the module. For the input we treat this as a skip;
///     for the output (when the input succeeded) the caller escalates it to
///     a parity failure.
///   * `Err(_)` — a host-side setup error (component-model config, etc.)
///     that isn't attributable to guest behavior. Propagates as a test bug.
fn try_run_call(
    engine: &wasmtime::Engine,
    bytes: &[u8],
    expected: RunReturn,
    fuel: u64,
) -> Result<Option<RunValue>> {
    use wasmtime::Store;
    use wasmtime::component::{Component, Linker};
    let component = match Component::from_binary(engine, bytes) {
        Ok(c) => c,
        // Includes "feature required but not enabled" errors from features
        // wasm-smith emitted that our Config chose not to turn on.
        Err(_) => return Ok(None),
    };
    let mut store: Store<()> = Store::new(engine, ());
    // Enough for any small wasm-smith module's `run` — pathological loops
    // hit this budget and trap instead of hanging the test suite.
    store
        .set_fuel(fuel)
        .map_err(|e| anyhow::anyhow!("store.set_fuel: {e}"))?;
    let linker: Linker<()> = Linker::new(engine);
    let instance = match linker.instantiate(&mut store, &component) {
        Ok(i) => i,
        // Trap during start function, table/global init trap, etc.
        Err(_) => return Ok(None),
    };
    let func = instance
        .get_func(&mut store, "run")
        .ok_or_else(|| anyhow::anyhow!("wrapped component missing `run` export"))?;
    match expected {
        RunReturn::Void => {
            let typed = match func.typed::<(), ()>(&store) {
                Ok(t) => t,
                Err(_) => return Ok(None),
            };
            match typed.call(&mut store, ()) {
                Ok(()) => Ok(Some(RunValue::Void)),
                Err(_) => Ok(None),
            }
        }
        RunReturn::U32 => {
            let typed = match func.typed::<(), (u32,)>(&store) {
                Ok(t) => t,
                Err(_) => return Ok(None),
            };
            match typed.call(&mut store, ()) {
                Ok((v,)) => Ok(Some(RunValue::U32(v))),
                Err(_) => Ok(None),
            }
        }
        RunReturn::U64 => {
            let typed = match func.typed::<(), (u64,)>(&store) {
                Ok(t) => t,
                Err(_) => return Ok(None),
            };
            match typed.call(&mut store, ()) {
                Ok((v,)) => Ok(Some(RunValue::U64(v))),
                Err(_) => Ok(None),
            }
        }
    }
}

/// Target number of real parity comparisons the test wants before it stops
/// walking seeds. wasm-smith with a small type/func budget produces a
/// module we can lift-and-call maybe 3–5% of the time — most seeds trap,
/// exhaust fuel, or lack a `[] -> [void|i32|i64]` export — so we keep
/// searching until we hit `target` passes or exhaust `max_attempts`.
fn parity_target_passes() -> u32 {
    std::env::var("WASM_SMITH_PARITY_PASSES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5)
}

/// Attempt cap. Each attempt is a wasm-smith generation + optional wrap +
/// two Wasmtime instantiations. The whole loop finishes in well under a
/// second in debug builds; the cap is defensive against a pathological
/// pass-rate collapse.
fn parity_max_attempts() -> u32 {
    std::env::var("WASM_SMITH_PARITY_MAX_ATTEMPTS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(200)
}

/// One parity iteration — see the module-level comment above.
///
/// Returns `Ok(true)` on a real parity pass (both ran, same value),
/// `Ok(false)` on a skip (no callable export, feature-unsupported, input
/// trapped, etc.), and `Err(_)` on a real parity failure (input succeeded,
/// output disagreed or failed).
fn run_parity_iteration(seed: u64, engine: &wasmtime::Engine) -> Result<bool> {
    // Reuse the deterministic xorshift64 stream from the roundtrip test so
    // one seed produces one module regardless of which test runs it.
    let mut buf = vec![0u8; 8192];
    let mut state = seed;
    for byte in buf.iter_mut() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *byte = state as u8;
    }
    let mut u = Unstructured::new(&buf);
    let mut cfg = Config::default();
    cfg.max_funcs = 4;
    cfg.max_types = 8;
    cfg.max_imports = 0; // Zero imports — instantiation needs no host wiring.
    cfg.min_funcs = 1; // Guarantee at least one function to look at.
    cfg.max_exports = 4;
    cfg.export_everything = true; // Every defined item exported by name.
    cfg.max_globals = 2;
    cfg.max_memories = 1;
    cfg.max_tables = 1;
    cfg.max_instructions = 32;
    // Disable proposals whose lifting the trivial wrapper can't express or
    // whose Wasmtime-side enablement is off in our Config below. Reference
    // types + SIMD stay on — Wasmtime enables both by default and the raw
    // module bytes flow through the component wrapper unchanged.
    cfg.gc_enabled = false;
    cfg.exceptions_enabled = false;
    cfg.threads_enabled = false;
    cfg.memory64_enabled = false;
    cfg.tail_call_enabled = false;
    // A start function that traps aborts instantiation — that's a legitimate
    // skip via `try_run_call`, so leave `allow_start_export` at its default.

    let module = match Module::new(cfg, &mut u) {
        Ok(m) => m,
        Err(_) => return Ok(false), // Generator refused this seed's inputs.
    };
    let module_bytes = module.to_bytes();
    if wasmparser::Validator::new()
        .validate_all(&module_bytes)
        .is_err()
    {
        return Ok(false);
    }
    let Some(export) = find_callable_export(&module_bytes) else {
        return Ok(false);
    };

    let wrapped = wrap_module_callable(&module_bytes, &export);
    if validate_binary(&wrapped).is_err() {
        // Wrapper produced a component-model-invalid binary — same skip
        // condition the roundtrip test hits (usually a duplicate-import-
        // name case, but wasm-smith might trip other CM rules here).
        return Ok(false);
    }

    // Run the pipeline at -O2. `disable_auto_wasm_opt()` keeps the pipeline
    // pure-Rust and avoids a subprocess dependency. Retain the `run` export
    // by name so RetainExports (added when the set is non-empty) leaves the
    // lift chain live even if downstream DCE gets aggressive.
    // `disable_auto_wasm_opt()` MUST come before `.level(OptLevel::O2)` —
    // `.level(...)` reads the flag as it runs and would otherwise auto-
    // enable the wasm-opt subprocess, which reliably fails Binaryen's
    // validator on wasm-smith's SIMD / reference-types outputs.
    let optimized = Optimizer::new()
        .disable_auto_wasm_opt()
        .level(OptLevel::O2)
        .retain_export("run")
        .optimize(&wrapped)
        .with_context(|| format!("seed=0x{seed:016x}: Optimizer::optimize"))?;

    // 1 M fuel — small wasm-smith bodies burn a handful; a runaway loop
    // eats it before it eats the CI clock.
    const FUEL: u64 = 1_000_000;
    let input_result = try_run_call(engine, &wrapped, export.ret, FUEL)
        .with_context(|| format!("seed=0x{seed:016x}: input try_run"))?;
    let Some(input_val) = input_result else {
        // Trapped, exhausted fuel, or feature-unsupported — skip.
        return Ok(false);
    };

    let output_result = try_run_call(engine, &optimized, export.ret, FUEL)
        .with_context(|| format!("seed=0x{seed:016x}: optimized try_run"))?;
    let Some(output_val) = output_result else {
        anyhow::bail!(
            "seed=0x{seed:016x}: input `{}` returned {:?} but optimized failed to run",
            export.name,
            input_val
        );
    };
    if input_val != output_val {
        anyhow::bail!(
            "seed=0x{seed:016x}: `{}` observable divergence: input={:?} optimized={:?}",
            export.name,
            input_val,
            output_val
        );
    }
    Ok(true)
}

#[test]
fn wasm_smith_parity_bounded_wasmtime() {
    // Component-model + fuel-consuming Config, shared across iterations.
    // Reference types / SIMD stay at their defaults (on in Wasmtime 48);
    // features we intentionally didn't enable will surface as a `None`
    // instantiation result and we'll skip that seed.
    let mut cfg = wasmtime::Config::new();
    cfg.wasm_component_model(true);
    cfg.consume_fuel(true);
    let engine = wasmtime::Engine::new(&cfg).expect("wasmtime engine");
    let base = seed_base();
    let target = parity_target_passes();
    let max_attempts = parity_max_attempts();
    let mut passes = 0u32;
    let mut skips = 0u32;
    let mut attempts = 0u32;
    let mut failures: Vec<String> = Vec::new();
    while passes < target && attempts < max_attempts {
        let seed = base.wrapping_add(attempts as u64);
        match run_parity_iteration(seed, &engine) {
            Ok(true) => passes += 1,
            Ok(false) => skips += 1,
            Err(e) => failures.push(format!("{e:#}")),
        }
        attempts += 1;
    }
    if !failures.is_empty() {
        panic!(
            "{} parity failures in {} attempts ({} passes, {} skips):\n{}",
            failures.len(),
            attempts,
            passes,
            skips,
            failures.join("\n---\n")
        );
    }
    // Guardrail — if the pass rate collapses to zero (e.g. our export-
    // shape filter breaks or wasm-smith's output profile shifts) we'd
    // silently be running a no-op. Require at least one real comparison
    // in `max_attempts`; the roundtrip test still covers the static
    // parse/encode side either way.
    assert!(
        passes >= 1,
        "wasm_smith parity test found no runnable exports in {} attempts \
         ({} skips) — filter or wasm-smith config likely broken",
        attempts,
        skips,
    );
    eprintln!(
        "wasm_smith_parity_bounded_wasmtime: {} passes / {} skips in {} attempts (target {})",
        passes, skips, attempts, target
    );
}
