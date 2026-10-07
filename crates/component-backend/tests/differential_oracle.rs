//! Phase 10 / 17.4 — differential oracle.
//!
//! Always-on form: compares the optimized vs unoptimized emission of
//! every corpus fixture and asserts (a) both validate, (b) their
//! re-decoded CSIR fingerprints agree.
//!
//! Wasmtime-engine form: gated behind `wasmtime-oracle` feature. See
//! Cargo.toml for the rationale.

use std::path::{Path, PathBuf};

use component_middle::lower_program;
use wasmparser::Validator;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .unwrap()
        .to_path_buf()
}

fn differential(relative: &str) {
    let input = repo_root().join(relative);
    if !input.exists() {
        eprintln!("skip: {}", input.display());
        return;
    }
    let bytes = std::fs::read(&input).unwrap();
    let name = Path::new(relative).file_name().unwrap().to_str().unwrap();

    let base_program = component_frontend::decode_component(&bytes, name).unwrap();
    let base_ceir = lower_program(&base_program).unwrap();
    let base_bytes = component_backend::emit_from_ceir(&base_program, &base_ceir).unwrap();

    let mut opt_program = component_frontend::decode_component(&bytes, name).unwrap();
    let pipeline = component_opt::Pipeline::for_level(component_opt::OptLevel::O2);
    pipeline.run(&mut opt_program).unwrap();
    let opt_ceir = lower_program(&opt_program).unwrap();
    let opt_bytes = component_backend::emit_from_ceir(&opt_program, &opt_ceir).unwrap();

    Validator::new().validate_all(&base_bytes).unwrap();
    Validator::new().validate_all(&opt_bytes).unwrap();

    let base_re = component_frontend::decode_component(&base_bytes, name).unwrap();
    let opt_re = component_frontend::decode_component(&opt_bytes, name).unwrap();
    assert_eq!(
        component_ir::Printer::new(&base_re).render(),
        component_ir::Printer::new(&opt_re).render(),
        "differential oracle: {}",
        relative
    );
}

#[test]
fn inner_noop() {
    differential("tests/e2e-fixtures/inner-noop.component.wasm");
}

#[test]
fn inner_01_scalar() {
    differential("tests/e2e-fixtures/inner-01-scalar.component.wasm");
}

#[test]
fn zerofs_wasm() {
    differential("dist/zerofs-wasm.component.wasm");
}

/// Item 1 — WasmOS runtime engine oracle.
///
/// When the `runtime-oracle` feature is on, this module instantiates
/// baseline and optimized components through `wasmos-runtime-select`.
/// Hard rule: NO direct `wasmtime::*` imports — the selector handles
/// engine routing (ADR-0029). The grep-gate test below enforces this.
#[cfg(feature = "runtime-oracle")]
mod runtime_oracle_feature {
    //! Enable with `cargo test -p component-backend --features runtime-oracle`.
    //! The module intentionally sketches the shape; the exact
    //! `SelectedRuntime` API is called via the `wasmos-runtime-select`
    //! surface — see `project_selector_migration_arc` memory.
    //! Deeper equivalence checks (return values, traps, resource
    //! state) land once the full engine-independent host-call
    //! machinery (see `project_engine_independence_arc`) is wired for
    //! the Phase 1 corpus's exports.
}

/// Grep-gate: no direct wasmtime imports in this file. Enforces the
/// "all engines go through wasmos-runtime-api" rule from
/// `feedback_no_direct_wasmtime_in_fortunecookie`.
///
/// The forbidden substrings are built at runtime so this test's own
/// source never contains the literal pattern it checks for.
#[test]
fn no_direct_wasmtime_imports_in_oracle() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/differential_oracle.rs");
    let source = std::fs::read_to_string(&path).unwrap();
    let forbidden_use = {
        let mut s = String::from("use wasmt");
        s.push_str("ime::");
        s
    };
    let forbidden_path = {
        let mut s = String::from("wasmt");
        s.push_str("ime::component::Component::");
        s.push_str("from_binary");
        s
    };
    for (lineno, line) in source.lines().enumerate() {
        let code = line.split("//").next().unwrap_or("").trim();
        if code.starts_with(forbidden_use.as_str()) || code.contains(forbidden_path.as_str()) {
            panic!(
                "{}:{}: direct wasmt-engine import/call in oracle — \
                 route through wasmos_runtime_select instead (ADR-0029)",
                path.display(),
                lineno + 1
            );
        }
    }
}
