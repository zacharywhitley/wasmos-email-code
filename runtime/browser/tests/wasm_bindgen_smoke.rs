//! Slice 3 (2026-09-27) browser test harness scaffold.
//!
//! Runs under `wasm-pack test` — either `--node` (fast, no
//! display needed) or `--headless --firefox` / `--chrome`. This
//! file compiles ONLY on `wasm32-unknown-unknown`; on the native
//! host it is invisible to `cargo test` (the `#![cfg(...)]` gate
//! at the top skips the whole file).
//!
//! ## Running
//!
//! ```sh
//! # Node.js target — simplest, exercises the adapter shape
//! # without needing a browser or display.
//! wasm-pack test --node runtime/browser
//!
//! # Headless browser — the real browser environment. Needs
//! # geckodriver or chromedriver on PATH.
//! wasm-pack test --headless --firefox runtime/browser
//! ```
//!
//! ## Scope
//!
//! Slice 2 (skeleton) covers native-host tests in
//! `src/lib.rs`'s `mod tests`. This file is where the FIRST
//! in-browser assertion lives — currently just that the
//! `BrowserRuntime` skeleton constructor runs cleanly under
//! wasm-bindgen. Slice 3 grows this into a real
//! `slice3_import_free_roundtrip` shape once the
//! `browser-sdk` feature has a real `sdk::JsDriver`
//! implementation.

#![cfg(target_arch = "wasm32")]

use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
use wasmos_runtime_api::Runtime;
use wasmos_runtime_browser::BrowserRuntime;

// Run these tests in a browser (headless-firefox / chrome /
// safari) when invoked as `wasm-pack test --headless --<engine>`.
// `wasm-pack test --node` overrides this to run under Node.js's
// V8 without touching the browser knob.
wasm_bindgen_test_configure!(run_in_browser);

/// Slice 2 skeleton reaches wasm32 cleanly and reports its
/// implementation identity — the smallest signal that
/// `BrowserRuntime::new()` runs inside a JS host.
#[wasm_bindgen_test]
fn skeleton_reports_browser_implementation() {
    let rt = BrowserRuntime::new();
    let meta = rt.metadata();
    assert_eq!(meta.implementation, "browser");
}
