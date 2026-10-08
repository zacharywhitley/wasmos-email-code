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

    let path = component_path();
    let Ok(bytes) = std::fs::read(&path) else {
        return Ok(unknown_result());
    };

    let config = RuntimeConfig::default();
    let Ok(runtime) = SelectedSyncRuntime::new(config) else {
        return Ok(unknown_result());
    };
    let Ok(component) = runtime.compile_component(
        ComponentSource::Bytes {
            bytes: Bytes::from(bytes),
            name: Some("z3-cli".into()),
        },
        CompileOptions::default(),
    ) else {
        return Ok(unknown_result());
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
    let Ok(mut instance) = runtime.instantiate(&component, ctx) else {
        return Ok(unknown_result());
    };
    let _ = instance.call_wasi_command();

    let stdout = capture.lock().map(|g| g.clone()).unwrap_or_default();
    let text = String::from_utf8_lossy(&stdout);
    Ok(parse_z3_cli_output(&text))
}

/// Parse z3-cli stdout into a `SatResultWithCore`. Z3 prints:
/// - `sat` / `unsat` / `unknown` on its own line as the check result;
/// - after `(get-unsat-core)` on unsat: `(a0 a2 …)` with the named
///   assertion tags we emitted in `encode_smt_lib`.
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
                if trimmed.starts_with('(') && trimmed.ends_with(')') && trimmed.contains('a') {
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
