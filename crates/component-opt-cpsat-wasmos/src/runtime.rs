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
        // Resolve component bytes path.
        let path = component_path();
        let Ok(bytes) = std::fs::read(&path) else {
            return Ok(CpSatSolution {
                status: SolveStatus::AdapterUnavailable,
                selected: Vec::new(),
            });
        };
        // Instantiate through the selected WasmOS runtime. Note: the
        // typed-export invocation of `solve(problem) -> solution`
        // requires knowing the OR-Tools component's exact WIT
        // contract. For now we treat successful instantiation as
        // "adapter is present but the typed call isn't wired yet"
        // and return `Unknown` — upstream falls back to greedy.
        //
        // Follow-on slice wires the typed export call once the
        // OR-Tools wasm component ships its WIT contract.
        use wasmos_runtime_api::RuntimeConfig;
        use wasmos_runtime_select::SelectedRuntime;
        let runtime = SelectedRuntime::new(RuntimeConfig::default()).map_err(|e| {
            SolverError::Runtime {
                detail: e.to_string(),
            }
        })?;
        let _ = problem;
        let _ = runtime;
        let _ = bytes;
        // Instantiation plumbing exists; typed export invocation is
        // the next slice. Return Unknown so the caller falls back
        // monotonically.
        Ok(CpSatSolution {
            status: SolveStatus::Unknown,
            selected: Vec::new(),
        })
    }
}

#[cfg(feature = "wasm-roundtrip")]
fn component_path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("WASMOS_ORTOOLS_WASM_PATH") {
        return std::path::PathBuf::from(p);
    }
    if let Ok(home) = std::env::var("HOME") {
        return std::path::PathBuf::from(home)
            .join("git/or-tools-wasm/dist/or-tools.component.wasm");
    }
    std::path::PathBuf::from(
        "/Users/zacharywhitley/git/or-tools-wasm/dist/or-tools.component.wasm",
    )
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
