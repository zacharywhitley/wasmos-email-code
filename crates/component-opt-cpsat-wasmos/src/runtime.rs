//! Item II-1 — CP-SAT wasm roundtrip through `wasmos-runtime-api`.
//!
//! The default build ships `solve_via_wasm` as a function that returns
//! `UNKNOWN` + a `missing-component` reason, which `CpSatMarshalPlanner`
//! translates into `Fallback`. When `--features wasm-roundtrip` is on,
//! the function instantiates the OR-Tools wasm component through
//! `wasmos_runtime_select::SelectedRuntime` and sends the marshaled
//! problem across.
//!
//! Hard rule: no `wasmtime::*` imports here. The runtime abstraction
//! handles engine selection per ADR-0029.

use crate::CpSatProblem;

/// Result from the CP-SAT solver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpSatSolution {
    pub status: SolveStatus,
    /// Indices (0..=n_vars-1) of selected candidates when status is
    /// Optimal or Feasible.
    pub selected: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SolveStatus {
    Optimal,
    Feasible,
    Infeasible,
    Unknown,
    ModelInvalid,
    /// The OR-Tools wasm component wasn't available (file missing,
    /// path env var unset, or feature `wasm-roundtrip` not enabled).
    AdapterUnavailable,
}

#[derive(Debug, thiserror::Error)]
pub enum SolverError {
    #[error("adapter unavailable: {reason}")]
    AdapterUnavailable { reason: &'static str },
    #[error("marshaling: {detail}")]
    Marshaling { detail: String },
    #[error("runtime: {detail}")]
    Runtime { detail: String },
}

/// Primary entry. Loads the OR-Tools component bytes from
/// `WASMOS_ORTOOLS_WASM_PATH` (default:
/// `~/git/or-tools-wasm/dist/or-tools.component.wasm`) and solves the
/// problem. Falls back to `AdapterUnavailable` on any missing-dep
/// path.
pub fn solve_via_wasm(
    problem: &CpSatProblem,
    _timeout_ms: u64,
) -> Result<CpSatSolution, SolverError> {
    #[cfg(not(feature = "wasm-roundtrip"))]
    {
        let _ = problem;
        return Ok(CpSatSolution {
            status: SolveStatus::AdapterUnavailable,
            selected: Vec::new(),
        });
    }
    #[cfg(feature = "wasm-roundtrip")]
    {
        solve_via_wasm_impl(problem)
    }
}

#[cfg(feature = "wasm-roundtrip")]
fn solve_via_wasm_impl(problem: &CpSatProblem) -> Result<CpSatSolution, SolverError> {
    use bytes::Bytes;
    use wasmos_runtime_api::{
        config::OptimizationLevel, wasi::WasiEnvironment, CompileOptions, ComponentSource,
        ExecutionContext, RuntimeConfig,
    };
    use wasmos_runtime_select::SelectedSyncRuntime;

    let path = component_path();
    let Ok(wasm_bytes) = std::fs::read(&path) else {
        return Ok(CpSatSolution {
            status: SolveStatus::AdapterUnavailable,
            selected: Vec::new(),
        });
    };

    // OR-Tools uses C++ exceptions, so the backing runtime must have
    // `wasm_exceptions` on. Non-fatal on failure — fall back
    // monotonically. `WASMOS_ORTOOLS_DIAG=1` surfaces the failure
    // point on stderr for triage.
    let diag = std::env::var_os("WASMOS_ORTOOLS_DIAG").is_some();
    // OR-Tools' solvers.wasm is ~40 MB; cranelift at the default
    // optimisation level spends tens of seconds per compile. We're
    // calling a short-lived solve inside an optimizer pipeline, so
    // compile-time wins over execution-speed. `OptimizationLevel::None`
    // targets fast compile with no code-gen opts.
    let config = RuntimeConfig::default()
        .with_wasm_exceptions(true)
        .with_optimization(OptimizationLevel::None);
    let runtime = match SelectedSyncRuntime::new(config) {
        Ok(r) => r,
        Err(e) => {
            if diag {
                eprintln!("cpsat: SelectedSyncRuntime::new failed: {e}");
            }
            return Ok(adapter_unavailable());
        }
    };
    let component = match runtime.compile_component(
        ComponentSource::Bytes {
            bytes: Bytes::from(wasm_bytes),
            name: Some("or-tools-solvers".into()),
        },
        CompileOptions::default(),
    ) {
        Ok(c) => c,
        Err(e) => {
            if diag {
                eprintln!("cpsat: compile_component failed: {e}");
            }
            return Ok(adapter_unavailable());
        }
    };
    // OR-Tools' module init calls wasi:clocks/monotonic-clock on the
    // very first instantiation. Wire a minimal `WasiEnvironment` with
    // default (closed) stdio + no preopens — enough to satisfy the
    // standard WASI imports its C++ runtime pulls in.
    let ctx = ExecutionContext::new().with_wasi(WasiEnvironment::default());
    let mut instance = match runtime.instantiate(&component, ctx) {
        Ok(i) => i,
        Err(e) => {
            if diag {
                eprintln!("cpsat: instantiate failed: {e}");
            }
            return Ok(adapter_unavailable());
        }
    };

    let cp_problem = encode_cp_problem(problem);
    let export_name = "ortools:solver/solve-ez@0.1.0#solve-cp-ez";
    let returned = match instance.call_export(export_name, &[cp_problem]) {
        Ok(v) => v,
        Err(e) => {
            if diag {
                eprintln!("cpsat: call_export({export_name}) failed: {e}");
            }
            return Ok(adapter_unavailable());
        }
    };
    if diag {
        eprintln!("cpsat: call_export returned {} value(s)", returned.len());
        for (i, v) in returned.iter().enumerate() {
            eprintln!("cpsat:   [{}] kind={}", i, v.kind());
        }
    }

    decode_solution(&returned)
}

#[cfg(feature = "wasm-roundtrip")]
fn adapter_unavailable() -> CpSatSolution {
    CpSatSolution {
        status: SolveStatus::AdapterUnavailable,
        selected: Vec::new(),
    }
}

/// Marshal `CpSatProblem` into the `cp-problem` record expected by
/// `ortools:solver/solve-ez.solve-cp-ez`.
///
/// Shape (from `~/git/or-tools-wasm/wit/ortools/ortools.wit`):
/// ```wit
/// record cp-term { var: u32, coef: s64 }
/// record cp-var  { lower: s64, upper: s64 }
/// record cp-constraint { terms: list<cp-term>, lower: s64, upper: s64 }
/// record cp-problem {
///   vars: list<cp-var>,
///   constraints: list<cp-constraint>,
///   objective: list<cp-term>,
/// }
/// ```
///
/// Our candidates are 0/1 variables (selection), so each `cp-var`
/// gets `[0, 1]` bounds. Boolean clauses translate into integer
/// linear constraints over those binaries. CP-SAT minimizes `objective`.
#[cfg(feature = "wasm-roundtrip")]
fn encode_cp_problem(problem: &CpSatProblem) -> wasmos_runtime_api::Value {
    use wasmos_runtime_api::Value;
    const S64_MIN: i64 = i64::MIN;
    const S64_MAX: i64 = i64::MAX;

    let vars: Vec<Value> = (0..problem.n_vars)
        .map(|_| {
            Value::Record(vec![
                ("lower".into(), Value::S64(0)),
                ("upper".into(), Value::S64(1)),
            ])
        })
        .collect();

    let mut constraints: Vec<Value> = Vec::new();

    // implies(a, b): -x_a + x_b >= 0  →  [0, +inf].
    for (a, b) in &problem.implies {
        constraints.push(cp_constraint_record(
            &[(*a, -1), (*b, 1)],
            0,
            S64_MAX,
        ));
    }
    // excludes(a, b): x_a + x_b <= 1 → [-inf, 1].
    for (a, b) in &problem.excludes {
        constraints.push(cp_constraint_record(
            &[(*a, 1), (*b, 1)],
            S64_MIN,
            1,
        ));
    }
    // exactly_one(S): sum(S) in [1, 1].
    for group in &problem.exactly_one {
        let terms: Vec<(usize, i64)> = group.iter().map(|&i| (i, 1)).collect();
        constraints.push(cp_constraint_record(&terms, 1, 1));
    }
    // at_most_one(S): sum(S) in [-inf, 1].
    for group in &problem.at_most_one {
        let terms: Vec<(usize, i64)> = group.iter().map(|&i| (i, 1)).collect();
        constraints.push(cp_constraint_record(&terms, S64_MIN, 1));
    }
    // at_least_one(S): sum(S) in [1, +inf].
    for group in &problem.at_least_one {
        let terms: Vec<(usize, i64)> = group.iter().map(|&i| (i, 1)).collect();
        constraints.push(cp_constraint_record(&terms, 1, S64_MAX));
    }
    // linear_le(coefs, bound): sum(coefs) in [-inf, bound].
    for (coefs, bound) in &problem.linear_le {
        constraints.push(cp_constraint_record(coefs, S64_MIN, *bound));
    }

    let objective: Vec<Value> = problem
        .objective_coefs
        .iter()
        .enumerate()
        .filter(|(_, c)| **c != 0)
        .map(|(i, c)| cp_term_record(i, *c))
        .collect();

    Value::Record(vec![
        ("vars".into(), Value::List(vars)),
        ("constraints".into(), Value::List(constraints)),
        ("objective".into(), Value::List(objective)),
    ])
}

#[cfg(feature = "wasm-roundtrip")]
fn cp_term_record(var: usize, coef: i64) -> wasmos_runtime_api::Value {
    use wasmos_runtime_api::Value;
    Value::Record(vec![
        ("var".into(), Value::U32(var as u32)),
        ("coef".into(), Value::S64(coef)),
    ])
}

#[cfg(feature = "wasm-roundtrip")]
fn cp_constraint_record(
    terms: &[(usize, i64)],
    lower: i64,
    upper: i64,
) -> wasmos_runtime_api::Value {
    use wasmos_runtime_api::Value;
    let term_list: Vec<Value> = terms
        .iter()
        .map(|(v, c)| cp_term_record(*v, *c))
        .collect();
    Value::Record(vec![
        ("terms".into(), Value::List(term_list)),
        ("lower".into(), Value::S64(lower)),
        ("upper".into(), Value::S64(upper)),
    ])
}

/// Decode the `result<solution, solve-error>` wire return into
/// `CpSatSolution`. Translates the `status-code` enum into
/// `SolveStatus` and keeps `values` indices whose value rounds to 1.
#[cfg(feature = "wasm-roundtrip")]
fn decode_solution(returned: &[wasmos_runtime_api::Value]) -> Result<CpSatSolution, SolverError> {
    use wasmos_runtime_api::Value;
    let Some(top) = returned.first() else {
        return Err(SolverError::Marshaling {
            detail: "solve-cp-ez returned zero values".into(),
        });
    };

    // `result<ok, err>` lowers to `Value::Result(Result<Option<Box<Value>>, Option<Box<Value>>>)`.
    let solution_val: &Value = match top {
        Value::Result(Ok(Some(v))) => v.as_ref(),
        Value::Result(Ok(None)) => {
            return Err(SolverError::Marshaling {
                detail: "solve-cp-ez returned empty result<ok=()>".into(),
            });
        }
        Value::Result(Err(_)) => {
            return Ok(CpSatSolution {
                status: SolveStatus::ModelInvalid,
                selected: Vec::new(),
            });
        }
        other => other,
    };

    let Value::Record(fields) = solution_val else {
        return Err(SolverError::Marshaling {
            detail: format!("expected record solution, got {:?}", solution_val.kind()),
        });
    };

    let mut status = SolveStatus::Unknown;
    let mut values: Vec<f64> = Vec::new();
    for (name, v) in fields {
        match (name.as_str(), v) {
            ("status", Value::Enum(tag)) => {
                status = status_from_tag(tag);
            }
            ("status", Value::Variant { discriminant, .. }) => {
                status = status_from_tag(discriminant);
            }
            ("values", Value::List(items)) => {
                values = items
                    .iter()
                    .map(|v| match v {
                        Value::F64(x) => *x,
                        _ => 0.0,
                    })
                    .collect();
            }
            _ => {}
        }
    }

    let selected: Vec<usize> = values
        .iter()
        .enumerate()
        .filter(|(_, v)| v.round() as i64 == 1)
        .map(|(i, _)| i)
        .collect();

    Ok(CpSatSolution { status, selected })
}

#[cfg(feature = "wasm-roundtrip")]
fn status_from_tag(tag: &str) -> SolveStatus {
    match tag {
        "optimal" => SolveStatus::Optimal,
        "feasible" => SolveStatus::Feasible,
        "infeasible" => SolveStatus::Infeasible,
        "unbounded" | "not-solved" => SolveStatus::Unknown,
        _ => SolveStatus::Unknown,
    }
}

#[cfg(feature = "wasm-roundtrip")]
fn component_path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("WASMOS_ORTOOLS_WASM_PATH") {
        return std::path::PathBuf::from(p);
    }
    if let Ok(home) = std::env::var("HOME") {
        return std::path::PathBuf::from(home).join("git/or-tools-wasm/dist/ortools-solvers.wasm");
    }
    std::path::PathBuf::from("/Users/zacharywhitley/git/or-tools-wasm/dist/ortools-solvers.wasm")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_build_returns_adapter_unavailable() {
        let problem = CpSatProblem {
            n_vars: 0,
            implies: Vec::new(),
            excludes: Vec::new(),
            exactly_one: Vec::new(),
            at_most_one: Vec::new(),
            at_least_one: Vec::new(),
            linear_le: Vec::new(),
            objective_coefs: Vec::new(),
            primary: "latency",
            timeout_ms: 100,
        };
        let result = solve_via_wasm(&problem, 100).unwrap();
        // On default build (no wasm-roundtrip feature): adapter unavailable.
        // On feature build: either adapter unavailable (no on-disk
        // component) or Unknown (plumbing not fully wired).
        assert!(matches!(
            result.status,
            SolveStatus::AdapterUnavailable | SolveStatus::Unknown
        ));
    }
}
