//! Native driver for the wasmosctl composed-provider end-to-end
//! smoke.
//!
//! Two shared helpers:
//!
//! - [`fixture_path`] — canonical location of the composed `.wasm`
//!   (wasmos-secure-log-admin ⊕ secure-log-file).
//! - [`skip_message`] — the "regenerate the fixture" hint the
//!   integration test in `tests/smoke.rs` prints when the fixture
//!   is missing so `cargo test` output has one canonical recipe.
//!
//! All assertion logic lives in `tests/smoke.rs`; keeping it in the
//! integration-test dir means the host `Cargo.toml` never gets
//! pulled into a downstream that depends on this crate as a
//! library (nothing does today; that scoping is a defensive choice
//! mirroring `tests/e2e-audit-wasm/host/src/lib.rs`).

use std::path::PathBuf;

/// Absolute path to the composed fixture. The `wac plug` output in
/// `../README.md` writes to exactly this location.
#[must_use]
pub fn fixture_path() -> PathBuf {
    // CARGO_MANIFEST_DIR = tests/e2e-wasmosctl-composed/host/
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop(); // tests/e2e-wasmosctl-composed/
    p.push("fixtures/composed.wasm");
    p
}

/// Hint printed by the smoke `#[test]` when the fixture is missing.
/// Duplicates the recipe from `../README.md` so `cargo test` output
/// is enough for an operator to unstick themselves without reading a
/// second file.
#[must_use]
pub fn skip_message(fixture: &std::path::Path) -> String {
    format!(
        "missing composed fixture at {}. Regenerate via:\n\
         \n\
         # one-time: secure-log runtime component (from ~/git/secure-log)\n\
         cd ~/git/secure-log && bash scripts/build-components.sh\n\
         # -> dist/secure-log-file.wasm\n\
         \n\
         # per-change: admin provider cdylib\n\
         cargo build --manifest-path crates/wasmos-secure-log-admin/Cargo.toml \\\n\
         \x20\x20--target wasm32-wasip2 --release\n\
         \n\
         # composition: plug secure-log-file into the admin provider\n\
         wac plug \\\n\
         \x20\x20--plug ~/git/secure-log/dist/secure-log-file.wasm \\\n\
         \x20\x20crates/wasmos-secure-log-admin/target/wasm32-wasip2/release/\\\n\
wasmos_secure_log_admin.wasm \\\n\
         \x20\x20-o {}\n\
         \n\
         See `tests/e2e-wasmosctl-composed/README.md` for the full recipe,\n\
         including the known WASI-version-alignment caveat inherited from\n\
         `tests/e2e-audit-wasm/`.",
        fixture.display(),
        fixture.display(),
    )
}
