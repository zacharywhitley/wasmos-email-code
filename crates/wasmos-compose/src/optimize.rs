//! Post-compose optimizer hook + inspection report.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum OptLevelSpec {
    O0,
    O1,
    O2,
    O3,
    Oz,
}

impl OptLevelSpec {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::O0 => "-O0",
            Self::O1 => "-O1",
            Self::O2 => "-O2",
            Self::O3 => "-O3",
            Self::Oz => "-Oz",
        }
    }
}

/// One pass remark surfaced in an `OptimizeReport`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RemarkEntry {
    pub pass: String,
    pub subject: String,
    pub detail: String,
}

/// What the composer-time optimizer did (or declined to do) on one
/// composed component. The point of this record is the `rejected`
/// list: those are the hot-path boundaries the composer could NOT
/// optimize, with the specific guard that tripped. A developer
/// seeing a rejection in a hot WIT interface knows to either
/// address the guard (resource identity, authority widening, etc.)
/// or accept the boundary cost.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OptimizeReport {
    /// `-O2`, `-O3`, etc.
    pub level: String,
    /// How many pipeline iterations ran before fixpoint.
    pub iterations: u32,
    /// Total passes that returned `Changed`.
    pub applied_pass_count: u32,
    /// Composed-component size before the hook ran.
    pub size_before: u64,
    /// Composed-component size after the hook ran.
    pub size_after: u64,
    /// Transformations applied — "here are the boundaries that got
    /// elided, adapters that got fused, dead-code that got dropped."
    pub applied: Vec<RemarkEntry>,
    /// Transformations considered but DECLINED — "here is the
    /// specific guard that stopped the composer." The signal that
    /// tells a developer their hot path still has a boundary.
    pub rejected: Vec<RemarkEntry>,
    /// Informational passes — census/accounting remarks that aren't
    /// per se transformations.
    pub info: Vec<RemarkEntry>,
}

impl OptimizeReport {
    /// Human-readable textual rendering (one line per remark,
    /// grouped). The CLI's `inspect-optimize` and `WASMOS_COMPOSE_TRACE`
    /// output use this.
    pub fn render(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        writeln!(
            out,
            "wasmos-compose: optimize {} — before={}B after={}B Δ={}B iters={} applied-passes={}",
            self.level,
            self.size_before,
            self.size_after,
            (self.size_after as i128) - (self.size_before as i128),
            self.iterations,
            self.applied_pass_count,
        )
        .ok();
        if !self.applied.is_empty() {
            writeln!(out, "  applied ({}):", self.applied.len()).ok();
            for r in &self.applied {
                writeln!(out, "    [{}] {}", r.pass, r.subject).ok();
                if !r.detail.is_empty() {
                    writeln!(out, "        — {}", r.detail).ok();
                }
            }
        }
        if !self.rejected.is_empty() {
            writeln!(
                out,
                "  rejected ({}) — these boundaries still pay their cost:",
                self.rejected.len(),
            )
            .ok();
            for r in &self.rejected {
                writeln!(out, "    [{}] {}", r.pass, r.subject).ok();
                if !r.detail.is_empty() {
                    writeln!(out, "        — reason: {}", r.detail).ok();
                }
            }
        }
        if !self.info.is_empty() {
            writeln!(out, "  info ({}):", self.info.len()).ok();
            for r in &self.info {
                writeln!(out, "    [{}] {}", r.pass, r.subject).ok();
                if !r.detail.is_empty() {
                    writeln!(out, "        — {}", r.detail).ok();
                }
            }
        }
        out
    }

    /// JSON serialization — convenience for `WASMOS_COMPOSE_REPORT=<path>`
    /// and any downstream monitoring glue.
    pub fn to_json_pretty(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }
}

/// Result of running the optimizer: bytes + the report describing
/// what happened. On any failure the input bytes come back unchanged
/// and `report` is `None`.
pub struct OptimizeOutcome {
    pub bytes: Vec<u8>,
    pub report: Option<OptimizeReport>,
}

/// Run `bytes` through the new component-opt chain. See [`apply`] for
/// the simpler "bytes-only" entry; this returns both bytes and the
/// inspection report.
///
/// Monotone size: with the pass-through safety-net inside
/// `component-backend::emit_from_ceir`, the output is byte-identical
/// to the input when no pass actually rewrote the program, and
/// strictly smaller when optimization applied. Callers can rely on
/// `output.bytes.len() <= input.len()`.
#[cfg(feature = "optimize")]
pub fn apply_with_report(bytes: Vec<u8>, level: OptLevelSpec) -> OptimizeOutcome {
    let input_len = bytes.len();
    match run_pipeline(&bytes, level) {
        Ok((optimized, mut report))
            if !optimized.is_empty() && optimized.len() <= input_len =>
        {
            report.size_before = input_len as u64;
            report.size_after = optimized.len() as u64;
            OptimizeOutcome {
                bytes: optimized,
                report: Some(report),
            }
        }
        _ => OptimizeOutcome {
            bytes,
            report: None,
        },
    }
}

#[cfg(not(feature = "optimize"))]
pub fn apply_with_report(bytes: Vec<u8>, _level: OptLevelSpec) -> OptimizeOutcome {
    OptimizeOutcome {
        bytes,
        report: None,
    }
}

/// Bytes-only convenience — discards the report. Kept for callers
/// that only need the optimized output.
#[cfg(feature = "optimize")]
pub fn apply(bytes: Vec<u8>, level: OptLevelSpec) -> Vec<u8> {
    apply_with_report(bytes, level).bytes
}

#[cfg(not(feature = "optimize"))]
pub fn apply(bytes: Vec<u8>, _level: OptLevelSpec) -> Vec<u8> {
    bytes
}

#[cfg(feature = "optimize")]
fn run_pipeline(bytes: &[u8], spec: OptLevelSpec) -> Result<(Vec<u8>, OptimizeReport), String> {
    use component_opt::explain::RemarkCategory;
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
    let run_report = pipeline
        .run(&mut program)
        .map_err(|e| format!("pipeline: {e}"))?;

    let ceir =
        component_middle::lower_program(&program).map_err(|e| format!("CSIR → CEIR: {e}"))?;
    let emitted =
        component_backend::emit_from_ceir(&program, &ceir).map_err(|e| format!("emit: {e}"))?;

    let mut applied = Vec::new();
    let mut rejected = Vec::new();
    let mut info = Vec::new();
    for r in run_report.remarks.iter() {
        let entry = RemarkEntry {
            pass: r.pass.to_string(),
            subject: r.subject.clone(),
            detail: r.detail.clone(),
        };
        match r.category {
            RemarkCategory::Applied => applied.push(entry),
            RemarkCategory::Rejected => rejected.push(entry),
            RemarkCategory::Info => info.push(entry),
        }
    }
    let report = OptimizeReport {
        level: spec.as_str().into(),
        iterations: run_report.iterations as u32,
        applied_pass_count: run_report.applied_pass_count as u32,
        size_before: bytes.len() as u64,
        size_after: emitted.len() as u64,
        applied,
        rejected,
        info,
    };
    Ok((emitted, report))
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
