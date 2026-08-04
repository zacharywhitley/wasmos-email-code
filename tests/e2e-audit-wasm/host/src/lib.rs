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
         # per-change: audit provider cdylib + component new\n\
         cargo build --manifest-path crates/wasmos-audit-provider/Cargo.toml \\\n\
         \x20\x20--target wasm32-wasip2 --release\n\
         wasm-tools component new \\\n\
         \x20\x20crates/wasmos-audit-provider/target/wasm32-wasip2/release/\\\n\
wasmos_audit_provider.wasm \\\n\
         \x20\x20-o crates/wasmos-audit-provider/target/wasm32-wasip2/release/\\\n\
wasmos_audit_provider.component.wasm\n\
         \n\
         # per-change: guest cdylib + component new\n\
         cargo build --manifest-path tests/e2e-audit-wasm/guest/Cargo.toml \\\n\
         \x20\x20--target wasm32-wasip2 --release\n\
         wasm-tools component new \\\n\
         \x20\x20tests/e2e-audit-wasm/guest/target/wasm32-wasip2/release/\\\n\
wasmos_audit_e2e_wasm_guest.wasm \\\n\
         \x20\x20-o tests/e2e-audit-wasm/guest/target/wasm32-wasip2/release/\\\n\
wasmos_audit_e2e_wasm_guest.component.wasm\n\
         \n\
         # composition: plug audit-provider and secure-log-file into the guest\n\
         wac plug \\\n\
         \x20\x20--plug crates/wasmos-audit-provider/target/wasm32-wasip2/release/\\\n\
wasmos_audit_provider.component.wasm \\\n\
         \x20\x20--plug ~/git/secure-log/dist/secure-log-file.wasm \\\n\
         \x20\x20tests/e2e-audit-wasm/guest/target/wasm32-wasip2/release/\\\n\
wasmos_audit_e2e_wasm_guest.component.wasm \\\n\
         \x20\x20-o {}\n\
         \n\
         Known prerequisites still open:\n\
         \x20 - WASI version alignment across the three components\n\
         \x20   (audit-provider vendors wasi:random@0.2.0; secure-log-file\n\
         \x20   ships against wasi:*@0.2.9). `wac plug` may reject the\n\
         \x20   graph; a WIT-adapter pass to lift audit-provider's\n\
         \x20   wasi:random import to 0.2.9 is the follow-up.\n\
         \n\
         Full context: docs/design/audit-e2e-wasm-harness.md",
        fixture.display(),
        fixture.display(),
    )
}
