//! Phase C — C2 canonical-option reader coverage.
//!
//! Snapshot-inspect tests for the extended `read_canon_options` /
//! `CanonOptions` / `CanonFunctionWiring::AsyncIntrinsic` surface added
//! in the Phase C C2 preparation PR. Each test loads a hand-authored
//! WAT fixture (rebuilt with `wasm-tools parse` per the fixtures'
//! README) and asserts on the debug-formatted `CanonFunctionWiring`
//! stream returned by `canon_functions_debug_for_test`.
//!
//! C2 has no downstream consumer for the new fields, so these are the
//! only visible regression gates that the reader is doing its job.
//! Snapshot-invariant discipline: none of these tests re-bless a
//! `tests/expected/**` snapshot; they only assert against inline
//! substrings. See `docs/design-async-phase-c2-canon-options.md`.

use std::fs;
use std::path::PathBuf;

use wit_js_bindgen::canon_functions_debug_for_test;

fn fixture_bytes(name: &str) -> Vec<u8> {
    let manifest = env!("CARGO_MANIFEST_DIR");
    let path = PathBuf::from(manifest).join("tests/fixtures/wasm").join(name);
    fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// 50-canon-post-return.wasm — a canon.lift carrying a `post-return`
/// option. Asserts `post_return_core_index: Some(_)` lands on the
/// lift's CanonOptions.
#[test]
fn c2_canon_post_return_surfaces() {
    let bytes = fixture_bytes("50-canon-post-return.wasm");
    let dump = canon_functions_debug_for_test(&bytes).expect("wiring");
    assert_eq!(
        dump.len(),
        1,
        "50-canon-post-return.wasm should contribute exactly one canon-section entry, got: {dump:#?}",
    );
    let entry = &dump[0];
    assert!(
        entry.contains("Lift"),
        "expected a canon Lift entry, got: {entry}"
    );
    assert!(
        entry.contains("post_return_core_index: Some("),
        "expected post_return_core_index to surface on the Lift's CanonOptions, got: {entry}"
    );
    // The lift's other options must still round-trip.
    assert!(
        entry.contains("memory_core_index: Some("),
        "expected memory_core_index to survive alongside post-return, got: {entry}"
    );
    assert!(
        entry.contains("realloc_core_index: Some("),
        "expected realloc_core_index to survive alongside post-return, got: {entry}"
    );
    // Async/callback must NOT accidentally light up.
    assert!(
        entry.contains("is_async: false"),
        "post-return-only lift must leave is_async at default false, got: {entry}"
    );
    assert!(
        entry.contains("callback_core_index: None"),
        "post-return-only lift must leave callback_core_index at default None, got: {entry}"
    );
}

/// 51-canon-async.wasm — a canon.lift carrying `async` + `callback`
/// options (P3 stackless-async lift shape). Asserts both `is_async:
/// true` and `callback_core_index: Some(_)` land on the CanonOptions.
#[test]
fn c2_canon_async_callback_surfaces() {
    let bytes = fixture_bytes("51-canon-async.wasm");
    let dump = canon_functions_debug_for_test(&bytes).expect("wiring");
    assert_eq!(
        dump.len(),
        1,
        "51-canon-async.wasm should contribute exactly one canon-section entry, got: {dump:#?}",
    );
    let entry = &dump[0];
    assert!(
        entry.contains("Lift"),
        "expected a canon Lift entry, got: {entry}"
    );
    assert!(
        entry.contains("is_async: true"),
        "expected is_async to surface as true, got: {entry}"
    );
    assert!(
        entry.contains("callback_core_index: Some("),
        "expected callback_core_index to surface, got: {entry}"
    );
    // A pure-async lift with no post-return must leave that field None.
    assert!(
        entry.contains("post_return_core_index: None"),
        "async lift without post-return must leave post_return_core_index at None, got: {entry}"
    );
}

/// 52-canon-string-utf16.wasm — a canon.lift returning `string` with
/// `string-encoding=utf16`. Asserts `string_encoding: Utf16` lands on
/// the CanonOptions. The emitter still assumes UTF-8 at C2 — this only
/// proves the discipline is *recorded*.
#[test]
fn c2_canon_string_utf16_surfaces() {
    let bytes = fixture_bytes("52-canon-string-utf16.wasm");
    let dump = canon_functions_debug_for_test(&bytes).expect("wiring");
    assert_eq!(
        dump.len(),
        1,
        "52-canon-string-utf16.wasm should contribute exactly one canon-section entry, got: {dump:#?}",
    );
    let entry = &dump[0];
    assert!(
        entry.contains("Lift"),
        "expected a canon Lift entry, got: {entry}"
    );
    assert!(
        entry.contains("string_encoding: Utf16"),
        "expected string_encoding to land on Utf16, got: {entry}"
    );
}
