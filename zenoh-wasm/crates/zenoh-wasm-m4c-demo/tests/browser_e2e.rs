// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Integration test — actually runs the demo body under a real browser
// via `wasm-bindgen-test-runner`. The runner boots a headless browser
// (Firefox via geckodriver, or Chromium via chromedriver) and pipes
// the wasm module's console output into the test log.
//
// This test is intentionally not gated on `cfg(target_family = "wasm")`
// because integration tests only compile for the target the caller
// passes to `cargo test --target ...` — with a non-wasm target the
// test simply won't link (the crate root's re-exports vanish), which
// is what we want on native / wasip2.
//
// Prerequisite for a green run: a `zenohd` (built with
// `--features transport_ws`) listening at the URL below. Override via
// `option_env!("ZENOH_M4C_URL")` at compile time — env vars don't
// exist in the browser at runtime, so the URL bakes into the wasm.

use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
use zenoh_wasm_m4c_demo::{run_demo, DemoResult};

// The runner MUST be a browser (not node.js) — the demo depends on
// `web_sys::WebSocket`, which does not exist under headless node.js
// without polyfills.
wasm_bindgen_test_configure!(run_in_browser);

// URL of the target `zenohd`. Loopback default matches the
// crate-local `.cargo/config.toml` reproducer recipe; override via
// `ZENOH_M4C_URL` at build time (e.g. `ZENOH_M4C_URL=ws://host:8080/
// cargo test --target wasm32-unknown-unknown`). Runtime env access is
// not available in the browser, so the URL bakes into the wasm at
// compile time.
const DEFAULT_URL: &str = "ws://127.0.0.1:7448";

fn target_url() -> &'static str {
    option_env!("ZENOH_M4C_URL").unwrap_or(DEFAULT_URL)
}

/// End-to-end run. Fails the test (via `panic!`) with a human-readable
/// reason if any step fails; passes silently if the full round-trip
/// works. Console output through `web_sys::console` shows up in the
/// wasm-bindgen-test-runner output, so a partial run can be diagnosed
/// even without the panic message.
#[wasm_bindgen_test]
async fn end_to_end_roundtrip() {
    // Panic hook: convert any panic (including one from inside
    // upstream `zenoh::open` — the class of failure M4b hit
    // pre-patch-0016 / -0017) into a legible console message before
    // the runner's own catch-and-panic reports it as a test failure.
    console_error_panic_hook::set_once();

    let url = target_url();
    match run_demo(url).await {
        DemoResult::Pass => {
            // Nothing more to assert — the run itself asserted the
            // payload equality inside run_demo, and every earlier
            // step short-circuited on error.
        }
        DemoResult::Fail(reason) => {
            panic!("m4c demo failed: {reason}");
        }
    }
}
