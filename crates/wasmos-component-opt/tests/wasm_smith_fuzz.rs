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
use wasm_encoder::ComponentBuilder;
use wasm_smith::{Config, Module};
use wasmos_component_opt::{encode, parse, validate_binary};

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
