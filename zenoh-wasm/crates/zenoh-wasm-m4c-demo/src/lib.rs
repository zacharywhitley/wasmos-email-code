// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 4c — browser end-to-end demo. See
// docs/milestone-4c-browser-websocket-run.md for the design record and run
// instructions. This crate is the browser-side symmetric closeout of M4a
// (native `zenohd`) and M4b (wasip2 + wasi:sockets/tcp): a browser guest
// speaks WebSocket to a real `zenohd` (built with `--features
// transport_ws`), and drives the full session-open + subscriber/put/echo
// flow through the M2c ↔ M3 ↔ M4c wasm portability chain.
//
// Two entry points are exposed:
//
//   1. `run_demo(url: &str)` — the shared async body, called by both:
//      - the `#[wasm_bindgen_test]` integration test in
//        `tests/browser_e2e.rs`,
//      - the browser JS binding below.
//   2. `#[wasm_bindgen] pub fn start(url: JsValue)` — a JS-callable
//      entry point that spawns the demo on the browser executor. Use
//      this when embedding the wasm in an HTML page.
//
// On any target other than `wasm32-unknown-unknown` this crate is a
// deliberately empty shim so that a `cargo check` invocation with
// `--no-default-features` succeeds on native and wasip2 too. This
// mirrors the M2d wasi-tcp-link and M4b wasip2-demo shape.

// The real payload lives behind a browser target-gate: on any other
// target the crate is essentially empty (matching the M2d /
// zenoh-wasm-link-ws-browser empty-shim pattern), and `cargo check
// --workspace` on native + wasip2 is unaffected.

#![cfg_attr(
    not(all(
        feature = "browser",
        target_family = "wasm",
        not(target_os = "wasi")
    )),
    allow(unused)
)]

#[cfg(all(
    feature = "browser",
    target_family = "wasm",
    not(target_os = "wasi")
))]
mod browser_main;

// Re-export the async body for the integration test to call. Public
// so `tests/browser_e2e.rs` (an integration test — separate crate as
// far as the compiler is concerned) can name it.
#[cfg(all(
    feature = "browser",
    target_family = "wasm",
    not(target_os = "wasi")
))]
pub use browser_main::{run_demo, DemoResult};

// JS-callable entry point. When the wasm module is loaded via
// `wasm-bindgen`'s init flow from an HTML page, JS can call
// `start(url)` to kick the demo off; results are surfaced through
// `console.log` / `console.error` via `web_sys::console`.
//
// Deliberately NOT a `#[wasm_bindgen(start)]` — that would auto-run
// on module init, which is fine for the wasm-bindgen-test scenario
// but leaves the HTML runner no way to pass a URL. Callers pass the
// URL explicitly.
#[cfg(all(
    feature = "browser",
    target_family = "wasm",
    not(target_os = "wasi")
))]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn start(url: wasm_bindgen::JsValue) {
    // Install the panic hook FIRST so any panic during setup surfaces
    // as a readable console.error rather than an opaque wasm trap.
    // Cheap idempotent operation; safe to call from every entry point.
    console_error_panic_hook::set_once();

    let url_str = url
        .as_string()
        .unwrap_or_else(|| "ws://127.0.0.1:7448".to_string());

    // Fire and forget — spawn the demo on the browser executor. The
    // caller (JS) does not `await` this; success or failure is
    // reported through the console. A future refinement could
    // return a Promise instead (via `wasm_bindgen_futures::future_
    // to_promise`) so JS callers can await it.
    wasm_bindgen_futures::spawn_local(async move {
        match run_demo(&url_str).await {
            DemoResult::Pass => {
                web_sys::console::log_1(&"[m4c] demo complete: PASS".into());
            }
            DemoResult::Fail(msg) => {
                web_sys::console::error_1(
                    &format!("[m4c] demo complete: FAIL: {msg}").into(),
                );
            }
        }
    });
}

// Compile-time smoke for the non-browser targets: the crate parses
// and the empty item list compiles under (native or wasip2)
// toolchains. Mirrors the empty-shim pattern from
// zenoh-wasm-link-ws-browser sec 1.
