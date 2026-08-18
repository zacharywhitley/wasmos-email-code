//! Native wasmtime driver for the chronos-guest composed-.wasm
//! end-to-end smoke (ADR-0015 §Rollout S3b continuation).
//!
//! Two shared helpers:
//!
//! - [`fixture_path`] — canonical location of the composed
//!   `.wasm` (chronos-guest ⊕ sqlink SQLite runtime component,
//!   optionally ⊕ audit-provider once §Rollout S3 lifts the audit
//!   import out of drafts).
//! - [`skip_message`] — the "regenerate the fixture" hint the
//!   integration test in `tests/smoke.rs` prints when the fixture
//!   is missing so `cargo test` output has one canonical recipe.
//!
//! All assertion logic lives in `tests/smoke.rs`; keeping it in the
//! integration-test dir means the host `Cargo.toml` never gets
//! pulled into a downstream that depends on this crate as a library
//! (nothing does today; that scoping is a defensive choice mirroring
//! `tests/e2e-audit-wasm/host/src/lib.rs` and
//! `tests/e2e-wasm32/host/src/lib.rs`).

use std::path::PathBuf;

/// Absolute path to the composed fixture. The `wac plug` output in
/// `README.md` writes to exactly this location.
#[must_use]
pub fn fixture_path() -> PathBuf {
    // CARGO_MANIFEST_DIR = tests/e2e-chronos-guest-composed/host/
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop(); // tests/e2e-chronos-guest-composed/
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
         # one-time: sqlink SQLite runtime component (needs wasi-sdk)\n\
         cd ~/git/sqlink/sqlite-wasm && \\\n\
         \x20\x20./scripts/build-sqlite-lib-component-standalone-single-memory.sh\n\
         \n\
         # per-change: chronos-guest cdylib + component new\n\
         cargo build --manifest-path crates/wasmos-chronos-guest/Cargo.toml \\\n\
         \x20\x20--target wasm32-wasip2 --release\n\
         wasm-tools component new \\\n\
         \x20\x20crates/wasmos-chronos-guest/target/wasm32-wasip2/release/\\\n\
wasmos_chronos_guest.wasm \\\n\
         \x20\x20-o crates/wasmos-chronos-guest/target/wasm32-wasip2/release/\\\n\
wasmos_chronos_guest.component.wasm\n\
         \n\
         # composition: plug sqlink into chronos-guest\n\
         wac plug \\\n\
         \x20\x20--plug ~/git/sqlink/sqlite-wasm/target/wasm32-wasip2/release/\\\n\
sqlite_lib.standalone_single.component.wasm \\\n\
         \x20\x20crates/wasmos-chronos-guest/target/wasm32-wasip2/release/\\\n\
wasmos_chronos_guest.component.wasm \\\n\
         \x20\x20-o {}\n\
         \n\
         Full context: tests/e2e-chronos-guest-composed/README.md\n\
         Related docs:\n\
         \x20 - crates/wasmos-chronos-guest/README.md — the guest cdylib\n\
         \x20 - crates/wasmos-chronos-admin-client/README.md — the host client\n\
         \x20 - docs/adr/ADR-0015-chronos-scheduler.md §Rollout S3 / S3b",
        fixture.display(),
        fixture.display(),
    )
}
