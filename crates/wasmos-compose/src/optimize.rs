//! Post-compose optimizer hook.
//!
//! `compose()` ships bytes through this module after `compose_native_v2`
//! returns. When the hook is a no-op (env var unset) composed bytes
//! pass through unchanged. When active, the bytes flow through the
//! new two-level component-opt chain:
//!
//! ```text
//! compose_native_v2 → component-frontend::decode_component
//!                   → component-opt::Pipeline::run
//!                   → component-middle::lower_program
//!                   → component-backend::emit_from_ceir
//!                   → optimized bytes
//! ```
//!
//! Toggle via env:
//! - `WASMOS_COMPOSE_OPTIMIZE=1` or `=O2`  → run at `-O2` (balanced).
//! - `WASMOS_COMPOSE_OPTIMIZE=O0..O3|Oz`  → run at that level.
//! - unset or `=0` / `=off` / `=false`     → pass-through.
//!
//! Any failure (decode, verify, emit, invalid output) falls back to
//! the input bytes — the composer never corrupts output; worst case
//! is "optimization didn't run."

/// Decide whether the optimizer should run and at what level.
/// Returns `Some(opt_level)` when the hook is enabled.
pub fn parse_optimize_env() -> Option<OptLevelSpec> {
    let raw = std::env::var("WASMOS_COMPOSE_OPTIMIZE").ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "off" | "false" | "no" => None,
        "1" | "on" | "true" | "yes" | "default" | "o2" => Some(OptLevelSpec::O2),
        "o0" => Some(OptLevelSpec::O0),
        "o1" => Some(OptLevelSpec::O1),
        "o3" => Some(OptLevelSpec::O3),
        "oz" | "os" => Some(OptLevelSpec::Oz),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptLevelSpec {
    O0,
    O1,
    O2,
    O3,
    Oz,
}

/// Run `bytes` through the new component-opt chain. Returns the
/// optimized bytes on success, or the input unchanged on any failure.
///
/// Monotone size: with the pass-through safety-net inside
/// `component-backend::emit_from_ceir`, the output is byte-identical
/// to the input when no pass actually rewrote the program, and
/// strictly smaller when optimization applied. Callers can rely on
/// `output.len() <= input.len()`.
#[cfg(feature = "optimize")]
pub fn apply(bytes: Vec<u8>, level: OptLevelSpec) -> Vec<u8> {
    let input_len = bytes.len();
    match run_pipeline(&bytes, level) {
        Ok(optimized) if !optimized.is_empty() && optimized.len() <= input_len => optimized,
        _ => bytes,
    }
}

#[cfg(not(feature = "optimize"))]
pub fn apply(bytes: Vec<u8>, _level: OptLevelSpec) -> Vec<u8> {
    bytes
}

#[cfg(feature = "optimize")]
fn run_pipeline(bytes: &[u8], spec: OptLevelSpec) -> Result<Vec<u8>, String> {
    use component_opt::{OptLevel, Pipeline};

    let mut program = component_frontend::decode_component(bytes, "composed")
        .map_err(|e| format!("frontend decode: {e}"))?;
    component_ir::verify(&program).map_err(|errs| format!("verify failed: {errs:?}"))?;

    let level = match spec {
        OptLevelSpec::O0 => OptLevel::O0,
        OptLevelSpec::O1 => OptLevel::O1,
        OptLevelSpec::O2 => OptLevel::O2,
        OptLevelSpec::O3 => OptLevel::O3,
        OptLevelSpec::Oz => OptLevel::Oz,
    };
    let pipeline = Pipeline::for_level(level);
    pipeline
        .run(&mut program)
        .map_err(|e| format!("pipeline: {e}"))?;

    let ceir =
        component_middle::lower_program(&program).map_err(|e| format!("CSIR → CEIR: {e}"))?;
    let emitted =
        component_backend::emit_from_ceir(&program, &ceir).map_err(|e| format!("emit: {e}"))?;
    Ok(emitted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_toggle_variants() {
        std::env::remove_var("WASMOS_COMPOSE_OPTIMIZE");
        assert_eq!(parse_optimize_env(), None);

        for (raw, want) in [
            ("1", Some(OptLevelSpec::O2)),
            ("on", Some(OptLevelSpec::O2)),
            ("O2", Some(OptLevelSpec::O2)),
            ("o2", Some(OptLevelSpec::O2)),
            ("O0", Some(OptLevelSpec::O0)),
            ("O3", Some(OptLevelSpec::O3)),
            ("Oz", Some(OptLevelSpec::Oz)),
            ("Os", Some(OptLevelSpec::Oz)),
            ("off", None),
            ("0", None),
            ("false", None),
            ("gibberish", None),
        ] {
            std::env::set_var("WASMOS_COMPOSE_OPTIMIZE", raw);
            assert_eq!(parse_optimize_env(), want, "input: {raw:?}");
        }
        std::env::remove_var("WASMOS_COMPOSE_OPTIMIZE");
    }

    #[cfg(feature = "optimize")]
    #[test]
    fn apply_falls_back_on_garbage_input() {
        // Not valid wasm — the pipeline should fail, apply() returns
        // the input unchanged.
        let garbage = vec![0, 1, 2, 3];
        let out = apply(garbage.clone(), OptLevelSpec::O2);
        assert_eq!(out, garbage);
    }
}
