//! Cross-backend adapter validation.
//!
//! For each of the four ADR-0004 Layer-2 adapters — `adapter-wasm-cm`,
//! `adapter-wamr`, `adapter-js`, `adapter-endive` — verify that:
//!
//!   1. The built artefact exists on disk (skip with informative
//!      message if not — the build step hasn't been run).
//!   2. It parses + validates as a component via wasmtime's
//!      `Component::from_file` (i.e. it really IS a component, not
//!      a stray core module).
//!   3. Expected top-level exports are present (or in adapter-js's
//!      case: at least ONE runtime export shows up).
//!
//! Fills the "adapter-wasm-cm cross-backend validation on JS/WAMR"
//! item on the wasip3 punchlist.  Parallel in shape to
//! `wasip3_smoke.rs` — no host wiring is exercised (that would
//! require the actual host backends, which live in sibling repos
//! `wasmos-host-js` / `wasmos-host-wamr` / Endive/JVM); this smoke
//! is the componentization contract.
//!
//! Adapter output form differs per crate:
//! - `adapter-wasm-cm` — bare cargo + `wasm-tools component new`
//!   produces `.component.wasm`.  See `build-adapter-wasm-cm` in
//!   the workspace Justfile.
//! - `adapter-wamr` / `adapter-endive` — cargo-component build
//!   emits a component-form `.wasm` directly.
//! - `adapter-js` — bare cargo emits a core module; needs
//!   `wasm-tools component new` afterward.  The smoke tries both
//!   extensions.

use std::path::PathBuf;

use wasmtime::component::{types::ComponentItem, Component};
use wasmtime::Engine;

/// One row in the adapter table.  `expected_exports_any` matches if
/// at least one export contains any of the listed substrings — the
/// specific set differs per adapter, and full validation of the
/// export SHAPE lives in the composed-with-host smokes in sibling
/// repos.
struct Adapter {
    /// Cargo package name (used for the wasm filename).
    package: &'static str,
    /// Substrings expected to appear in at least one top-level
    /// export name.  Empty vec = "at least one export exists".
    expected_exports_any: &'static [&'static str],
}

const ADAPTERS: &[Adapter] = &[
    Adapter {
        package: "adapter-wasm-cm",
        expected_exports_any: &[
            "wasmos:runtime/component-model",
            "wasmos:runtime/info",
        ],
    },
    Adapter {
        package: "adapter-wamr",
        expected_exports_any: &["wasmos:runtime/info"],
    },
    Adapter {
        package: "adapter-js",
        expected_exports_any: &["wasmos:runtime/info"],
    },
    Adapter {
        package: "adapter-endive",
        expected_exports_any: &["wasmos:runtime/websocket"],
    },
];

/// Adapter recipes build under the workspace
/// `[profile.wasm-release]`, so `wasm-release/` is the canonical
/// output dir. The `release/` fallback covers users with a stale
/// pre-profile build still on disk.
fn target_dirs() -> [PathBuf; 2] {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    [
        root.join("target/wasm32-unknown-unknown/wasm-release"),
        root.join("target/wasm32-unknown-unknown/release"),
    ]
}

/// Resolve the built artefact.  Tries `<name>.component.wasm` first
/// (the `wasm-tools component new`-produced form) and falls back to
/// `<name>.wasm` (the cargo-component-produced form, or an
/// already-componentized bare-cargo output).
fn adapter_path(pkg: &str) -> Option<PathBuf> {
    let filename_base = pkg.replace('-', "_");
    for dir in target_dirs() {
        let component = dir.join(format!("{filename_base}.component.wasm"));
        if component.exists() {
            return Some(component);
        }
        let plain = dir.join(format!("{filename_base}.wasm"));
        if plain.exists() {
            return Some(plain);
        }
    }
    None
}

/// Assert the artefact is a valid component + returns the list of
/// top-level export names for the expectations check below.
fn validate_and_export_names(path: &PathBuf) -> Vec<String> {
    let engine = Engine::default();
    let component = Component::from_file(&engine, path).unwrap_or_else(|e| {
        panic!("Component::from_file({}) failed: {e}\n\
                (built artefact is not a valid wasm component — did the build produce a core module?)",
                path.display())
    });
    let ct = component.component_type();
    ct.exports(&engine).map(|(name, _item)| name.to_string()).collect::<Vec<_>>().into_iter()
        .filter(|_| {
            // Filter out non-interface item shapes if needed.  For
            // now, keep everything — the expected-substring match
            // handles differentiation.
            true
        })
        .collect()
}

fn check_adapter(a: &Adapter) {
    let Some(path) = adapter_path(a.package) else {
        let searched: Vec<String> = target_dirs()
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        eprintln!(
            "SKIP {}: build artefact not found in any of {}. \
             Run `cargo build -p {} --target wasm32-unknown-unknown --profile wasm-release` \
             (add `wasm-tools component new` for adapter-js and adapter-wasm-cm).",
            a.package,
            searched.join(", "),
            a.package,
        );
        return;
    };

    let exports = validate_and_export_names(&path);
    eprintln!(
        "OK   {} ({}) — {} export(s): {}",
        a.package,
        path.file_name().unwrap().to_string_lossy(),
        exports.len(),
        exports.join(", "),
    );

    if a.expected_exports_any.is_empty() {
        assert!(
            !exports.is_empty(),
            "{}: expected at least one top-level export, got none",
            a.package
        );
    } else {
        let matched = a
            .expected_exports_any
            .iter()
            .find(|needle| exports.iter().any(|exp| exp.contains(**needle)));
        assert!(
            matched.is_some(),
            "{}: none of {:?} appear in exports {:?}",
            a.package,
            a.expected_exports_any,
            exports,
        );
    }

    // Silence the unused-item warning for `ComponentItem` — kept
    // imported so future extensions of `validate_and_export_names`
    // can pattern-match on item kinds without a fresh import.
    let _phantom_ct = std::marker::PhantomData::<ComponentItem>;
}

#[test]
fn adapter_wasm_cm_validates_as_component() {
    check_adapter(&ADAPTERS[0]);
}

#[test]
fn adapter_wamr_validates_as_component() {
    check_adapter(&ADAPTERS[1]);
}

#[test]
fn adapter_js_validates_as_component() {
    check_adapter(&ADAPTERS[2]);
}

#[test]
fn adapter_endive_validates_as_component() {
    check_adapter(&ADAPTERS[3]);
}
