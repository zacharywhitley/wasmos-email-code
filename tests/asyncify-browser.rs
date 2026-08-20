//! Phase B PR 6 stub — cross-browser round-trip skeleton.
//!
//! Real implementation lives in the follow-up PR sequenced as
//! `docs/design-async-phase-b.md` §Sequencing item 6 and detailed in
//! `docs/design-async-phase-b-pr6-browser-ci.md`. Today this file only
//! exists so:
//!
//! - `cargo test --features asyncify --test asyncify-browser` compiles
//!   and produces `skip: ...` output on every host, keeping the
//!   default CI green while the follow-up PR is under review.
//! - The eventual PR has a home to grow into — four test fns, one per
//!   matrix cell, gated on the `WIT_JS_BINDGEN_BROWSER` env var so a
//!   `cargo test` invocation under a single browser only runs the
//!   matching fn.
//! - The Cargo feature gate matches `tests/asyncify.rs`: the whole
//!   file compiles-out under a default build (no `asyncify` feature),
//!   because the real implementation will transpile with
//!   `--async-fallback=asyncify` and depend on the `wasm-opt` crate.
//!
//! Matrix cells (see the design doc's `Browser matrix` section):
//!
//! - `chromium` — JSPI-native + Asyncify + Dual, both legs.
//! - `firefox`  — Asyncify + Dual (Asyncify leg).
//! - `webkit`   — Asyncify + Dual (Asyncify leg); Playwright's WebKit
//!                is not the shipping Safari, see §Risks.
//! - `workerd`  — Asyncify-only until Workerd's V8 ships JSPI; not a
//!                browser, may split to PR 6b if wiring cost is high.
//!
//! Skip discipline mirrors `tests/asyncify.rs` and `tests/jspi.rs`:
//! print a one-line `skip: <reason>` and `return;` — no `#[ignore]`,
//! because we want the skip to be visible in CI logs and to fail loud
//! if the env var is set but the implementation regresses.

#![cfg(feature = "asyncify")]

use std::env;

const IMPL_NOTE: &str =
    "implement in Phase B PR 6 — see docs/design-async-phase-b-pr6-browser-ci.md";

/// Read `WIT_JS_BINDGEN_BROWSER` and return `Some(value)` iff it
/// equals `expected`. Any other state — unset, empty, or another
/// engine — yields `None` so the caller can skip cleanly.
fn browser_matches(expected: &str) -> Option<String> {
    match env::var("WIT_JS_BINDGEN_BROWSER") {
        Ok(v) if v == expected => Some(v),
        Ok(_) => None,
        Err(_) => None,
    }
}

#[test]
fn browser_asyncify_round_trip_chromium() {
    if browser_matches("chromium").is_none() {
        eprintln!("skip: WIT_JS_BINDGEN_BROWSER != chromium; {IMPL_NOTE}");
        return;
    }
    eprintln!("skip: chromium leg not yet implemented; {IMPL_NOTE}");
}

#[test]
fn browser_asyncify_round_trip_firefox() {
    if browser_matches("firefox").is_none() {
        eprintln!("skip: WIT_JS_BINDGEN_BROWSER != firefox; {IMPL_NOTE}");
        return;
    }
    eprintln!("skip: firefox leg not yet implemented; {IMPL_NOTE}");
}

#[test]
fn browser_asyncify_round_trip_webkit() {
    if browser_matches("webkit").is_none() {
        eprintln!("skip: WIT_JS_BINDGEN_BROWSER != webkit; {IMPL_NOTE}");
        return;
    }
    eprintln!("skip: webkit leg not yet implemented; {IMPL_NOTE}");
}

#[test]
fn browser_asyncify_round_trip_workerd() {
    if browser_matches("workerd").is_none() {
        eprintln!("skip: WIT_JS_BINDGEN_BROWSER != workerd; {IMPL_NOTE}");
        return;
    }
    eprintln!("skip: workerd leg not yet implemented; {IMPL_NOTE}");
}
