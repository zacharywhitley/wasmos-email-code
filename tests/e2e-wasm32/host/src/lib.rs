//! Native wasmtime driver for the Chronos wasm32 end-to-end smoke.
//!
//! Two shared helpers:
//!
//! - [`fixture_path`] — canonical location of the composed
//!   `.wasm` (guest ⊕ sqlink runtime component).
//! - [`skip_message`] — the "regenerate the fixture" hint the
//!   integration test in `tests/smoke.rs` prints when the fixture
//!   is missing so `cargo test` output has one canonical recipe.
//!
//! All assertion logic lives in `tests/smoke.rs`; keeping it in the
//! integration-test dir means the host `Cargo.toml` never gets
//! pulled into a downstream that depends on this crate as a library
//! (nothing does today; that scoping is a defensive choice).

use std::path::PathBuf;

/// Absolute path to the composed fixture. The `wac plug` output in
/// `README.md` writes to exactly this location.
#[must_use]
pub fn fixture_path() -> PathBuf {
    // CARGO_MANIFEST_DIR = tests/e2e-wasm32/host/
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop(); // tests/e2e-wasm32/
    p.push("fixtures/composed.wasm");
    p
}

/// Hint printed by the smoke `#[test]` when the fixture is missing.
/// Duplicates the recipe from `README.md` so `cargo test` output is
/// enough for an operator to unstick themselves without reading a
/// second file.
#[must_use]
pub fn skip_message(fixture: &std::path::Path) -> String {
    format!(
        "missing composed fixture at {}. Regenerate via:\n\
         \n\
         # one-time: sqlink runtime component (needs wasi-sdk)\n\
         cd ~/git/sqlink/sqlite-wasm && \\\n\
         \x20\x20./scripts/build-sqlite-lib-component-standalone-single-memory.sh\n\
         \n\
         # per-change: guest cdylib + component new + wac plug\n\
         cargo build --manifest-path tests/e2e-wasm32/guest/Cargo.toml \\\n\
         \x20\x20--target wasm32-wasip2 --release\n\
         wasm-tools component new \\\n\
         \x20\x20tests/e2e-wasm32/guest/target/wasm32-wasip2/release/\\\n\
wasmos_chronos_e2e_wasm32_guest.wasm \\\n\
         \x20\x20-o tests/e2e-wasm32/guest/target/wasm32-wasip2/release/\\\n\
wasmos_chronos_e2e_wasm32_guest.component.wasm\n\
         wac plug \\\n\
         \x20\x20--plug ~/git/sqlink/sqlite-wasm/target/wasm32-wasip2/release/\\\n\
sqlite_lib.standalone_single.component.wasm \\\n\
         \x20\x20tests/e2e-wasm32/guest/target/wasm32-wasip2/release/\\\n\
wasmos_chronos_e2e_wasm32_guest.component.wasm \\\n\
         \x20\x20-o {}\n\
         \n\
         Prerequisites still open (2026-08-02):\n\
         \x20 - tokio LocalSet bridge (branch s7/tokio-localset-bridge)\n\
         \x20 - chrono clock + uuid v7 feature-flag fix for wasm32\n\
         \n\
         Full context: docs/design/chronos-wasm32-e2e-harness.md",
        fixture.display(),
        fixture.display(),
    )
}
