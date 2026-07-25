//! Smoke tests for the 6 wasip3 `-cm` components produced by the
//! sibling `wasi-rs` repo.
//!
//! Verifies each componentized wasm:
//!   1. Exists on disk (skip with informative message if not),
//!   2. Parses and validates as a component via `Component::from_file`,
//!   3. Exposes at least one expected exported interface.
//!
//! Full instantiation would need adapter-side host wiring for every
//! import each -cm makes (wasip2:host/primitives, wasmos:runtime/timers,
//! …). That is out of scope for a smoke pass; adapter-wasmtime already
//! exercises the wiring paths in the phase-1 / e2e_timers suites.
//!
//! Source of the components:
//!   $ cd ../wasi-rs && just build-wasip3-cm <crate>
//! Override the target directory with WASI_RS_TARGET (default
//! `../wasi-rs/target/wasm32-unknown-unknown/release`).

use std::path::PathBuf;

use wasmtime::component::{types::ComponentItem, Component};
use wasmtime::Engine;

fn wasip3_target_dir() -> PathBuf {
    if let Ok(v) = std::env::var("WASI_RS_TARGET") {
        return PathBuf::from(v);
    }
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop();
    p.push("wasi-rs/target/wasm32-unknown-unknown/release");
    p
}

fn component_path(basename: &str) -> PathBuf {
    let mut p = wasip3_target_dir();
    p.push(format!("{basename}.component.wasm"));
    p
}

struct Case {
    name: &'static str,
    basename: &'static str,
    expect_export_substring: &'static str,
}

const CASES: &[Case] = &[
    Case {
        name: "wasi-p3-random-cm",
        basename: "wasi_p3_random_cm",
        expect_export_substring: "random",
    },
    Case {
        name: "wasi-p3-clocks-cm",
        basename: "wasi_p3_clocks_cm",
        expect_export_substring: "clocks",
    },
    Case {
        name: "wasi-p3-cli-cm",
        basename: "wasi_p3_cli_cm",
        expect_export_substring: "cli",
    },
    Case {
        name: "wasi-p3-filesystem-cm",
        basename: "wasi_p3_filesystem_cm",
        expect_export_substring: "filesystem",
    },
    Case {
        name: "wasi-p3-sockets-cm",
        basename: "wasi_p3_sockets_cm",
        expect_export_substring: "sockets",
    },
    Case {
        name: "wasi-p3-http-cm",
        basename: "wasi_p3_http_cm",
        expect_export_substring: "http",
    },
];

fn run_case(case: &Case) {
    let path = component_path(case.basename);
    if !path.exists() {
        eprintln!(
            "SKIP {}: {} not found. Build via:\n  \
             cd ../wasi-rs && just build-wasip3-cm {}",
            case.name,
            path.display(),
            case.name
        );
        return;
    }

    let engine = Engine::default();
    let component = Component::from_file(&engine, &path)
        .unwrap_or_else(|e| panic!("{}: load/validate failed: {e}", case.name));

    let ty = component.component_type();
    let mut exported_interfaces = Vec::new();
    for (name, item) in ty.exports(&engine) {
        if let ComponentItem::ComponentInstance(_) = item.ty {
            exported_interfaces.push(name.to_string());
        }
    }
    assert!(
        !exported_interfaces.is_empty(),
        "{}: expected at least one exported interface, found none",
        case.name
    );
    let hit = exported_interfaces
        .iter()
        .any(|n| n.contains(case.expect_export_substring));
    assert!(
        hit,
        "{}: expected an export containing {:?}, found {:?}",
        case.name, case.expect_export_substring, exported_interfaces
    );
}

#[test]
fn smoke_wasi_p3_random_cm() { run_case(&CASES[0]); }

#[test]
fn smoke_wasi_p3_clocks_cm() { run_case(&CASES[1]); }

#[test]
fn smoke_wasi_p3_cli_cm() { run_case(&CASES[2]); }

#[test]
fn smoke_wasi_p3_filesystem_cm() { run_case(&CASES[3]); }

#[test]
fn smoke_wasi_p3_sockets_cm() { run_case(&CASES[4]); }

#[test]
fn smoke_wasi_p3_http_cm() { run_case(&CASES[5]); }
