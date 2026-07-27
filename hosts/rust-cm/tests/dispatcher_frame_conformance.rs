//! Drift detector for the checked-in dispatcher-frame v1 fixtures.
//!
//! Regenerates the golden fixtures into a tempdir via the same code
//! path the `emit_dispatcher_frame_fixtures` binary uses, then
//! byte-compares each file against the checked-in copy under
//! `tests/fixtures/dispatcher_frame_v1/`.
//!
//! Any mismatch means either:
//!   - the Rust reference encoder changed → regenerate:
//!     `cargo run --release --bin emit_dispatcher_frame_fixtures -p wasmcm-cm-host-rust`
//!   - the emitter definition changed but fixtures weren't refreshed.
//!
//! The fixtures are consumed by sibling ports (JS today under
//! `hosts/js-cm/test/dispatcher_frame.test.mjs`; WAMR later) as a
//! byte-parity contract, so drift MUST fail CI.

use std::fs;
use std::path::PathBuf;

// The emitter file has a `main()` used only by the binary target;
// when we pull it in as a module here we don't call it.
#[allow(dead_code)]
#[path = "../src/bin/emit_dispatcher_frame_fixtures.rs"]
mod emitter;

#[test]
fn checked_in_fixtures_match_current_emitter_output() {
    let crate_dir: PathBuf = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let checked_in = crate_dir.join("tests/fixtures/dispatcher_frame_v1");

    // Regenerate into a scratch dir; then diff each file.
    let scratch = tempfile::tempdir().expect("mk tempdir");
    let summary = emitter::emit_all(scratch.path()).expect("emit_all into tempdir");
    assert!(!summary.is_empty(), "emitter produced no fixtures");

    let mut names: Vec<String> = summary.iter().map(|(n, _)| n.clone()).collect();
    names.sort();

    for name in &names {
        let bin_name = format!("{name}.bin");
        let json_name = format!("{name}.json");

        let want_bin =
            fs::read(checked_in.join(&bin_name)).unwrap_or_else(|e| {
                panic!(
                    "missing checked-in fixture {}: {}. Run `cargo run --release \
                     --bin emit_dispatcher_frame_fixtures -p wasmcm-cm-host-rust` \
                     to regenerate.",
                    bin_name, e
                )
            });
        let got_bin = fs::read(scratch.path().join(&bin_name)).expect("scratch bin");
        assert_eq!(
            got_bin, want_bin,
            "byte drift in {bin_name}: the checked-in dispatcher-frame v1 fixture \
             disagrees with the current Rust emitter output. Regenerate with \
             `cargo run --release --bin emit_dispatcher_frame_fixtures \
             -p wasmcm-cm-host-rust`."
        );

        let want_json = fs::read_to_string(checked_in.join(&json_name)).unwrap_or_else(|e| {
            panic!("missing checked-in fixture {}: {}", json_name, e)
        });
        let got_json = fs::read_to_string(scratch.path().join(&json_name)).expect("scratch json");
        assert_eq!(
            got_json, want_json,
            "metadata drift in {json_name}: regenerate fixtures."
        );
    }
}
