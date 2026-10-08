//! Item II-2 — Z3 wasm roundtrip through `wasmos-runtime-api`.
//!
//! `check_sat` / `check_sat_with_core` encode the assertions as a
//! deterministic SMT-LIB script and send it to the Z3 wasm component
//! at `~/git/z3-wasm/` (via `WASMOS_Z3_WASM_PATH` override). The
//! default build returns `AdapterUnavailable` so the composing
//! `Z3SemanticChecker` falls back monotonically.
//!
//! Hard rule: no `wasmtime::*` imports here.

use crate::Assertion;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SatStatus {
    Sat,
    Unsat,
    Unknown,
    AdapterUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SatResultWithCore {
    pub status: SatStatus,
    /// When `status == Unsat`, assertion indices in the unsat core.
    pub core: Vec<usize>,
}

#[derive(Debug, thiserror::Error)]
pub enum Z3Error {
    #[error("adapter unavailable: {reason}")]
    AdapterUnavailable { reason: &'static str },
    #[error("marshaling: {detail}")]
    Marshaling { detail: String },
    #[error("runtime: {detail}")]
    Runtime { detail: String },
}

/// Encode assertions as a deterministic SMT-LIB script. Alpha-sorted
/// variable declarations; one assert per Assertion in input order.
pub fn encode_smt_lib(assertions: &[Assertion]) -> String {
    let mut out = String::new();
    out.push_str("(set-option :produce-unsat-cores true)\n");
    out.push_str("(set-logic ALL)\n");
    // Declare symbols lazily per assertion. The Z3 wasm component
    // decides SAT/UNSAT; we don't need theory-of-arrays or quantifier
    // instantiation here — authority is a Boolean conjunction, resource
    // lifetime is a precedence lattice reducible to difference logic.
    let mut declared: std::collections::BTreeSet<String> = Default::default();
    let mut assert_lines: Vec<String> = Vec::new();
    for (idx, a) in assertions.iter().enumerate() {
        match a {
            Assertion::AuthoritySubset {
                candidate,
                capability,
            } => {
                let sym = format!("auth_c{}_{}", candidate, sanitize(capability));
                if declared.insert(sym.clone()) {
                    out.push_str(&format!("(declare-const {} Bool)\n", sym));
                }
                assert_lines.push(format!("(assert (! {} :named a{}))\n", sym, idx));
            }
            Assertion::OwnBeforeDrop { actor, resource } => {
                let sym = format!(
                    "own_before_drop_{}_{}",
                    sanitize(actor),
                    sanitize(resource)
                );
                if declared.insert(sym.clone()) {
                    out.push_str(&format!("(declare-const {} Bool)\n", sym));
                }
                assert_lines.push(format!("(assert (! {} :named a{}))\n", sym, idx));
            }
            Assertion::BorrowBeforeOwnerDrops {
                borrower,
                owner,
                resource,
            } => {
                let sym = format!(
                    "borrow_lifetime_{}_{}_{}",
                    sanitize(borrower),
                    sanitize(owner),
                    sanitize(resource)
                );
                if declared.insert(sym.clone()) {
                    out.push_str(&format!("(declare-const {} Bool)\n", sym));
                }
                assert_lines.push(format!("(assert (! {} :named a{}))\n", sym, idx));
            }
        }
    }
    for line in &assert_lines {
        out.push_str(line);
    }
    out.push_str("(check-sat)\n");
    out.push_str("(get-unsat-core)\n");
    out
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// Check satisfiability of a plan's semantic encoding. Returns
/// `AdapterUnavailable` when the Z3 component isn't on disk.
pub fn check_sat_with_core(
    assertions: &[Assertion],
    _timeout_ms: u64,
) -> Result<SatResultWithCore, Z3Error> {
    let _smt = encode_smt_lib(assertions);
    #[cfg(not(feature = "wasm-roundtrip"))]
    {
        return Ok(SatResultWithCore {
            status: SatStatus::AdapterUnavailable,
            core: Vec::new(),
        });
    }
    #[cfg(feature = "wasm-roundtrip")]
    {
        check_sat_via_z3_cli(_smt)
    }
}

/// Submit the SMT-LIB script to the z3-cli wasi-command component
/// and parse its stdout. Compared to raw `z3-core` resource juggling,
/// this gives Z3's own SMT-LIB parser + unsat-core printer for free.
///
/// Monotone fallback on any failure (file missing, compile reject,
/// instantiate error, non-zero exit) — returns `Unknown` so the
/// composing checker falls back monotonically.
#[cfg(feature = "wasm-roundtrip")]
fn check_sat_via_z3_cli(smt: String) -> Result<SatResultWithCore, Z3Error> {
    use bytes::Bytes;
    use std::sync::{Arc, Mutex};
    use wasmos_runtime_api::{
        wasi::{WasiEnvironment, WasiStdinPipe},
        CompileOptions, ComponentSource, ExecutionContext, RuntimeConfig,
    };
    use wasmos_runtime_select::SelectedSyncRuntime;

    let diag = std::env::var_os("WASMOS_Z3_DIAG").is_some();
    let path = component_path();
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            if diag {
                eprintln!("z3: read {} failed: {e}", path.display());
            }
            return Ok(unknown_result());
        }
    };

    // Z3's wasm uses C++ exceptions (compiled from z3's cxx) — the
    // backing runtime must have `wasm_exceptions` on. The CLI
    // component is ~30 MB; opt out of code-gen optimisation to keep
    // compile time bounded (the component just interprets SMT-LIB
    // in a short-lived process).
    let config = RuntimeConfig::default()
        .with_wasm_exceptions(true)
        .with_optimization(wasmos_runtime_api::config::OptimizationLevel::None);
    let runtime = match SelectedSyncRuntime::new(config) {
        Ok(r) => r,
        Err(e) => {
            if diag {
                eprintln!("z3: SelectedSyncRuntime::new failed: {e}");
            }
            return Ok(unknown_result());
        }
    };
    let component = match runtime.compile_component(
        ComponentSource::Bytes {
            bytes: Bytes::from(bytes),
            name: Some("z3-cli".into()),
        },
        CompileOptions::default(),
    ) {
        Ok(c) => c,
        Err(e) => {
            if diag {
                eprintln!("z3: compile_component failed: {e}");
            }
            return Ok(unknown_result());
        }
    };

    let stdin = WasiStdinPipe::new();
    stdin.push(Bytes::from(smt.into_bytes()));
    stdin.close();
    let capture = Arc::new(Mutex::new(Vec::<u8>::new()));
    let mut wasi = WasiEnvironment::default();
    wasi.stdin = Some(stdin);
    wasi.capture_stdout = Some(capture.clone());
    wasi.args = vec!["z3".into(), "-in".into()];

    let ctx = ExecutionContext::new().with_wasi(wasi);
    let mut instance = match runtime.instantiate(&component, ctx) {
        Ok(i) => i,
        Err(e) => {
            if diag {
                eprintln!("z3: instantiate failed: {e}");
            }
            return Ok(unknown_result());
        }
    };
    match instance.call_wasi_command() {
        Ok(Ok(())) => {
            if diag {
                eprintln!("z3: wasi command exited success");
            }
        }
        Ok(Err(())) => {
            if diag {
                eprintln!("z3: wasi command exited failure");
            }
        }
        Err(e) => {
            if diag {
                eprintln!("z3: call_wasi_command failed: {e}");
            }
            return Ok(unknown_result());
        }
    }

    let stdout = capture.lock().map(|g| g.clone()).unwrap_or_default();
    if diag {
        eprintln!(
            "z3: captured {} byte(s) of stdout: {:?}",
            stdout.len(),
            String::from_utf8_lossy(&stdout),
        );
    }
    let text = String::from_utf8_lossy(&stdout);
    Ok(parse_z3_cli_output(&text))
}

/// Parse z3-cli stdout into a `SatResultWithCore`. Z3 prints:
/// - `sat` / `unsat` / `unknown` on its own line as the check result;
/// - after `(get-unsat-core)` on unsat: `(a0 a2 …)` with the named
///   assertion tags we emitted in `encode_smt_lib`;
/// - `(error "...")` lines when a query is illegal in context (e.g.
///   `(get-unsat-core)` after a sat check) — treated as diagnostics,
///   never as the core.
#[cfg(feature = "wasm-roundtrip")]
fn parse_z3_cli_output(text: &str) -> SatResultWithCore {
    let mut status = SatStatus::Unknown;
    let mut core_line: Option<&str> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        match trimmed {
            "sat" => status = SatStatus::Sat,
            "unsat" => status = SatStatus::Unsat,
            "unknown" => status = SatStatus::Unknown,
            _ => {
                if is_core_line(trimmed) {
                    core_line = Some(trimmed);
                }
            }
        }
    }
    let core = match (&status, core_line) {
        (SatStatus::Unsat, Some(line)) => {
            let inner = line.trim_start_matches('(').trim_end_matches(')');
            inner
                .split_ascii_whitespace()
                .filter_map(|tag| tag.strip_prefix('a').and_then(|n| n.parse::<usize>().ok()))
                .collect()
        }
        _ => Vec::new(),
    };
    SatResultWithCore { status, core }
}

/// A `(get-unsat-core)` line looks like `(a0 a2 a7)` — parens with
/// whitespace-separated `aN` tokens. An `(error "...")` or any other
/// S-expression trips this check out.
#[cfg(feature = "wasm-roundtrip")]
fn is_core_line(line: &str) -> bool {
    if !(line.starts_with('(') && line.ends_with(')')) {
        return false;
    }
    let inner = line.trim_start_matches('(').trim_end_matches(')').trim();
    if inner.is_empty() {
        return true;
    }
    inner.split_ascii_whitespace().all(|tok| {
        tok.strip_prefix('a')
            .map(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
            .unwrap_or(false)
    })
}

#[cfg(feature = "wasm-roundtrip")]
fn unknown_result() -> SatResultWithCore {
    SatResultWithCore {
        status: SatStatus::Unknown,
        core: Vec::new(),
    }
}

#[cfg(feature = "wasm-roundtrip")]
fn component_path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("WASMOS_Z3_WASM_PATH") {
        return std::path::PathBuf::from(p);
    }
    if let Ok(home) = std::env::var("HOME") {
        return std::path::PathBuf::from(home).join("git/z3-wasm/dist/z3-cli.component.wasm");
    }
    std::path::PathBuf::from("/Users/zacharywhitley/git/z3-wasm/dist/z3-cli.component.wasm")
}

#[cfg(all(test, feature = "wasm-roundtrip"))]
mod parser_tests {
    use super::*;

    #[test]
    fn core_line_detector_rejects_error_lines() {
        assert!(!is_core_line("(error \"line 6: no core\")"));
        assert!(!is_core_line("(sat 1)"));
    }

    #[test]
    fn core_line_detector_accepts_aN_lists() {
        assert!(is_core_line("(a0)"));
        assert!(is_core_line("(a0 a2 a7)"));
        assert!(is_core_line("()"));
    }

    #[test]
    fn parser_returns_sat_and_ignores_error_line() {
        let r = parse_z3_cli_output(
            "sat\n(error \"line 6 column 15: unsat core is not available\")\n",
        );
        assert_eq!(r.status, SatStatus::Sat);
        assert!(r.core.is_empty());
    }

    #[test]
    fn parser_returns_unsat_with_core() {
        let r = parse_z3_cli_output("unsat\n(a0 a2)\n");
        assert_eq!(r.status, SatStatus::Unsat);
        assert_eq!(r.core, vec![0, 2]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smt_encoding_is_deterministic() {
        let a = Assertion::AuthoritySubset {
            candidate: 0,
            capability: "filesystem".into(),
        };
        let s1 = encode_smt_lib(&[a.clone(), a.clone()]);
        let s2 = encode_smt_lib(&[a.clone(), a]);
        assert_eq!(s1, s2);
        assert!(s1.contains("(check-sat)"));
    }

    #[test]
    fn empty_assertions_still_produce_valid_script() {
        let s = encode_smt_lib(&[]);
        assert!(s.contains("(set-logic ALL)"));
        assert!(s.contains("(check-sat)"));
    }

    #[test]
    fn adapter_unavailable_on_default_build() {
        let result = check_sat_with_core(&[], 100).unwrap();
        assert!(matches!(
            result.status,
            SatStatus::AdapterUnavailable | SatStatus::Unknown
        ));
    }
}
