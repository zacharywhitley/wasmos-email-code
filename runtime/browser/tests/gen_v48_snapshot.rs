//! Slice 4b snapshot regeneration helper (native-only).
//!
//! Runs v48 through the conformance suite and writes the
//! canonical snapshot to
//! `runtime/browser/tests/fixtures/v48-conformance.snapshot`.
//! The browser-side `differential_snapshot.rs` test
//! `include_str!`s that file and diffs against a live
//! BrowserRuntime run in-browser.
//!
//! **Not part of the CI suite**. Runs only under
//! `WASMOS_REGEN_V48_SNAPSHOT=1` — otherwise the test skips
//! itself, so a normal `cargo test -p wasmos-runtime-browser`
//! on native doesn't rewrite the checked-in fixture.
//!
//! Regenerate:
//!
//! ```sh
//! WASMOS_REGEN_V48_SNAPSHOT=1 cargo test \
//!     -p wasmos-runtime-browser \
//!     --test gen_v48_snapshot
//! ```

// Native-only — the `browser-sdk` feature is off here, and
// wasm-bindgen-test would trip over `use tokio::runtime`.
#![cfg(not(target_arch = "wasm32"))]

use std::fs;
use std::path::PathBuf;

#[test]
fn regenerate_v48_baseline_snapshot() {
    if std::env::var("WASMOS_REGEN_V48_SNAPSHOT").is_err() {
        eprintln!(
            "skipping: set WASMOS_REGEN_V48_SNAPSHOT=1 to rewrite \
             runtime/browser/tests/fixtures/v48-conformance.snapshot"
        );
        return;
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()
        .expect("tokio runtime");

    let snapshot = rt.block_on(async {
        use wasmos_runtime_api::RuntimeConfig;
        use wasmos_runtime_conformance::run_conformance;
        use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

        let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())
            .expect("v48 constructs");
        let report = run_conformance(&runtime).await;
        report.render_snapshot()
    });

    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "tests",
        "fixtures",
        "v48-conformance.snapshot",
    ]
    .iter()
    .collect();
    fs::create_dir_all(path.parent().unwrap()).expect("mkdir fixtures");
    fs::write(&path, &snapshot).expect("write snapshot");
    eprintln!(
        "wrote {} bytes to {}",
        snapshot.len(),
        path.display()
    );
}
