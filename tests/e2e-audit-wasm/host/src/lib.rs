//! Native wasmtime driver for the wasmos-audit wasm32 end-to-end
//! smoke.
//!
//! Two shared helpers + a constant:
//!
//! - [`fixture_path`] — canonical location of the composed
//!   `.wasm` (guest ⊕ wasmos-audit-provider ⊕ secure-log).
//! - [`skip_message`] — the "regenerate the fixture" hint the
//!   integration test in `tests/smoke.rs` prints when the fixture
//!   is missing so `cargo test` output has one canonical recipe.
//! - [`LOG_PATH_ENV`] — env var the host sets to steer the guest's
//!   `secure-log:log/log.open` config. Kept in sync with the
//!   `LOG_PATH_ENV` constant in
//!   `../guest/src/lib.rs`; changing one MUST change the other.
//!
//! All assertion logic lives in `tests/smoke.rs`; keeping it in
//! the integration-test dir means the host `Cargo.toml` never gets
//! pulled into a downstream that depends on this crate as a
//! library (nothing does today; that scoping is a defensive
//! choice mirroring `tests/e2e-wasm32/host/src/lib.rs`).

use std::path::PathBuf;

/// Absolute path to the composed fixture. The `wac plug` output in
/// `README.md` writes to exactly this location.
#[must_use]
pub fn fixture_path() -> PathBuf {
    // CARGO_MANIFEST_DIR = tests/e2e-audit-wasm/host/
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop(); // tests/e2e-audit-wasm/
    p.push("fixtures/composed.wasm");
    p
}

/// Env var the wasmtime host sets in the guest environment so the
/// guest's `secure-log:log/log.open` call picks a per-test tempdir
/// path. Must match the constant of the same name in
/// `../guest/src/lib.rs`.
pub const LOG_PATH_ENV: &str = "WASMOS_AUDIT_LOG_PATH";

/// Hint printed by the smoke `#[test]` when the fixture is missing.
/// Duplicates the recipe from `README.md` so `cargo test` output is
/// enough for an operator to unstick themselves without reading a
/// second file.
#[must_use]
pub fn skip_message(fixture: &std::path::Path) -> String {
    format!(
        "missing composed fixture at {}. Regenerate via:\n\
         \n\
         # one-time: secure-log runtime component (from ~/git/secure-log)\n\
         cd ~/git/secure-log && bash scripts/build-components.sh\n\
         # -> dist/secure-log-file.wasm  (the audit smoke uses the file backend;\n\
         #    the SQLite backend has additional sqlite:extension/* imports and\n\
         #    is currently out of scope for this smoke — see the design doc)\n\
         \n\
         # per-change: audit-provider cdylib (wasm32-wasip2 emits a component directly)\n\
         cargo build --manifest-path crates/wasmos-audit-provider/Cargo.toml \\\n\
         \x20\x20--target wasm32-wasip2 --release\n\
         \n\
         # per-change: guest cdylib\n\
         cargo build --manifest-path tests/e2e-audit-wasm/guest/Cargo.toml \\\n\
         \x20\x20--target wasm32-wasip2 --release\n\
         \n\
         # composition: wac compose (NOT `wac plug`) — the guest AND the audit-provider\n\
         # both import secure-log:log/log; `wac plug` would instantiate secure-log-file\n\
         # twice and the guest's log.open() would land on a different store than the one\n\
         # the audit-provider then appends into. The recipe file names one shared\n\
         # secure-log instance and wires it into both consumers.\n\
         wac compose \\\n\
         \x20\x20-d secure-log:file=$HOME/git/secure-log/dist/secure-log-file.wasm \\\n\
         \x20\x20-d wasmos:provider=crates/wasmos-audit-provider/target/wasm32-wasip2/release/\\\n\
wasmos_audit_provider.wasm \\\n\
         \x20\x20-d wasmos:guest=tests/e2e-audit-wasm/guest/target/wasm32-wasip2/release/\\\n\
wasmos_audit_e2e_wasm_guest.wasm \\\n\
         \x20\x20-o {} \\\n\
         \x20\x20tests/e2e-audit-wasm/fixtures/compose.wac\n\
         \n\
         Full context: docs/design/audit-e2e-wasm-harness.md",
        fixture.display(),
        fixture.display(),
    )
}
