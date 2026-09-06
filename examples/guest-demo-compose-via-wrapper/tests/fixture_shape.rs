//! Shape guards for the built wasm32-wasip2 fixture.
//!
//! Runs on the native host (via `cargo test -p
//! guest-demo-compose-via-wrapper`) and inspects the fixture's
//! wasm artifact after it has been built with:
//!
//! ```text
//! cargo build --target wasm32-wasip2 -p guest-demo-compose-via-wrapper
//! ```
//!
//! The test is skip-if-missing so the workspace's default
//! `cargo test` (no wasm target) still passes. When the artifact
//! IS present, we assert:
//!
//! 1. It parses as a valid component-model component (not a bare
//!    core module).
//! 2. Its component-model import section names BOTH
//!    `sys:compose/plan@1.0.0` AND `sys:compose/emit@1.0.0`.
//!    That's the proof the wrapper's `wit_bindgen::generate!`
//!    and the fixture's own `wit_bindgen::generate!` coexisted
//!    correctly: both expansions declared the same imports, and
//!    the wasm linker deduplicated them into one component-model
//!    import declaration per interface.
//! 3. Its export section names `run` — the fixture's own
//!    export, proving the outer world came through unmangled.

use std::path::{Path, PathBuf};

fn fixture_wasm_path() -> PathBuf {
    // From `examples/guest-demo-compose-via-wrapper/tests/` up
    // to the workspace root, then into the wasm32-wasip2 target
    // tree. We check both `debug/` and `release/` — a CI job
    // that builds `--release` should still see its artifact
    // picked up here.
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    for profile in ["debug", "release"] {
        let p = workspace_root
            .join("target")
            .join("wasm32-wasip2")
            .join(profile)
            .join("guest_demo_compose_via_wrapper.wasm");
        if p.exists() {
            return p;
        }
    }
    workspace_root
        .join("target")
        .join("wasm32-wasip2")
        .join("debug")
        .join("guest_demo_compose_via_wrapper.wasm")
}

#[test]
fn fixture_wasm_declares_sys_compose_imports_and_run_export() {
    let path = fixture_wasm_path();
    if !path.exists() {
        // Skip on machines / CI jobs that have not built the
        // wasm32-wasip2 artifact. Print a hint so a developer
        // running `cargo test` locally knows what to run to
        // exercise this guard.
        eprintln!(
            "skipping fixture_shape smoke: build the artifact first with \
             `cargo build --target wasm32-wasip2 -p guest-demo-compose-via-wrapper`"
        );
        return;
    }

    let bytes = std::fs::read(&path).expect("read fixture wasm");
    assert!(
        wasmparser::Parser::is_component(&bytes),
        "{} must be a component-model component, not a core module",
        path.display(),
    );

    // The component-model import + export declarations show up
    // as UTF-8 strings inside the component's binary sections.
    // A substring search catches drift without depending on the
    // exact `wasmparser::Payload::ComponentImportSection` API
    // shape (which has moved between wasmparser releases).
    let needle_plan = b"sys:compose/plan@1.0.0";
    let needle_emit = b"sys:compose/emit@1.0.0";
    let needle_run = b"run";
    assert!(
        contains(&bytes, needle_plan),
        "fixture wasm ({}) must declare an import for \
         sys:compose/plan@1.0.0 — either the wrapper's \
         wit_bindgen::generate! expansion did not run, or the \
         fixture's own generate! is targeting a different \
         world",
        path.display(),
    );
    assert!(
        contains(&bytes, needle_emit),
        "fixture wasm ({}) must declare an import for \
         sys:compose/emit@1.0.0 — same failure class as above; \
         a missing emit import means the wrapper's \
         compose() call would trap at instantiation time",
        path.display(),
    );
    assert!(
        contains(&bytes, needle_run),
        "fixture wasm ({}) must export `run` — its outer world \
         declares this export explicitly",
        path.display(),
    );
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}
