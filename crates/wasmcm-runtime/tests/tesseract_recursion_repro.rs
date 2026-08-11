//! Native regression for the tesseract-browser cross-scope walker
//! false-positive (ADR-0026 F.6, DuckLink 2026-08-10).
//!
//! Companion to `hosts/rust/tests/tesseract_recursion_repro.rs`. That
//! test drives the wasm-compiled runtime-guest through its C-ABI (the
//! same call the browser makes); this one drives the same
//! `Runtime<E>::instantiate_with_imports` code path natively via
//! `WasmtimeCoreEngine`, giving faster iteration on the marshal
//! walker without paying the wasm→host boundary cost on every rebuild.
//!
//! **Before the fix (commit 7000309):** `instantiate_with_imports`
//! surfaces `RuntimeError::Unsupported("recursive value type at
//! TypeIdx(1) — the marshal walker re-entered the same type on a
//! single resolution chain; cross-scope projection may have
//! substituted an outer Ref that loops back to itself")`.
//!
//! **Post-fix:** the walker clears the cross-scope projection through
//! the Component-level synthetic-type sidecar
//! (`Component::mint_synthetic` + `resolve_synthetic`) and the call
//! proceeds through synthesis. It then reaches the tesseract-core
//! module's `_initialize` constructor, which invokes
//! `monotonic_clock_now` through the first browser:* host callback;
//! our stubs return `Unsupported`, which surfaces here as an engine
//! trap wrapped in `RuntimeError::Engine(_)` — a distinct enum arm
//! from `RuntimeError::Unsupported(_)`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_runtime::{HostCallbackDispatch, HostProviderId, ImportedInstance, Runtime, RuntimeError};

const IMPORT_NAMES: &[&str] = &[
    "browser:crypto/random@0.1.0",
    "browser:time/monotonic@0.2.0",
    "browser:time/wall@0.2.0",
    "browser:fetch/fetch@0.2.0",
    "browser:process/args@0.1.0",
    "browser:process/env@0.1.0",
    "browser:process/exit@0.1.0",
    "browser:stdio/types@0.1.0",
    "browser:stdio/stdin@0.1.0",
    "browser:stdio/stdout@0.1.0",
    "browser:stdio/stderr@0.1.0",
    "browser:filesystem/types@0.2.2",
    "browser:filesystem/preopens@0.2.2",
    "browser:filesystem/files@0.2.2",
];

fn tesseract_browser_path() -> PathBuf {
    // Prefer env override so CI or a different checkout can point the
    // test at its own dist blob without touching source.
    if let Ok(p) = std::env::var("TESSERACT_BROWSER_WASM") {
        return PathBuf::from(p);
    }
    // Default: neighbouring tesseract-wasm checkout under $HOME/git.
    let home = std::env::var("HOME").expect("HOME set");
    PathBuf::from(home).join("git/tesseract-wasm/dist/tesseract-browser.wasm")
}

#[test]
fn tesseract_browser_instantiate_clears_cross_scope_walker() {
    let path = tesseract_browser_path();
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!(
                "SKIP: tesseract-browser.wasm not found at {} ({e}). \
                 Set TESSERACT_BROWSER_WASM to override.",
                path.display()
            );
            return;
        }
    };

    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let component = wasmcm_parser::parse(&bytes).expect("component parses cleanly");
    let component = Arc::new(component);

    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    for (idx, name) in IMPORT_NAMES.iter().enumerate() {
        let dispatch: HostCallbackDispatch = Arc::new(|_func_idx, _args| {
            Err(RuntimeError::Unsupported(
                "tesseract repro stub dispatcher — not meant to be invoked".into(),
            ))
        });
        imports.insert(
            (*name).to_string(),
            ImportedInstance::HostCallback {
                provider_id: HostProviderId((idx + 1) as u32),
                // Generous upper bound: the largest browser:* interface
                // (filesystem/files) has ~17 funcs; 64 covers every
                // present or near-future member.
                num_funcs: 64,
                dispatch,
                memory: None,
            },
        );
    }

    match rt.instantiate_with_imports(component.clone(), imports) {
        Ok(_) => {
            println!("instantiate succeeded end-to-end — walker cleared cleanly");
        }
        Err(RuntimeError::Unsupported(msg)) => {
            // The marshal walker's cycle-guard surfaces via `Unsupported`.
            assert!(
                !msg.contains("recursive value type"),
                "REGRESSION: ADR-0026 F.6 marshal fix regressed — walker \
                 re-tripped on tesseract-browser. Full msg: {msg}"
            );
            println!(
                "instantiate refused with Unsupported (non-recursion): {msg}"
            );
        }
        Err(other) => {
            // Non-Unsupported errors (engine trap when the constructor
            // calls monotonic_clock_now through our stub) are the
            // expected post-fix outcome — the walker has cleared and
            // we've entered guest code that touched an import our stub
            // deliberately refuses. Log and pass.
            println!(
                "instantiate reached guest constructor before erroring (expected): {other}"
            );
        }
    }
}
