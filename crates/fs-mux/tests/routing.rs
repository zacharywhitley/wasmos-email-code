//! Additional integration-level coverage for the routing predicates.
//!
//! Live end-to-end coverage — composing the mux with two real backends and
//! driving `wasi:filesystem` calls through wasmtime — is #[ignore]-gated
//! below because it depends on:
//!   - a mux-compatible backend build (adapter that exports the
//!     `mux:fs/backend-a` and `-b` interfaces over a wasi:filesystem
//!     provider), and
//!   - `wac compose` producing a valid graph.
//!
//! Neither is landed here yet (see README.md `Composition recipe -> Backend
//! shim` and `Follow-up work`). The gate keeps the test infrastructure
//! discoverable without breaking `cargo test -p fs-mux`.

use fs_mux::{prefix_preopen, ProviderTag};

#[test]
fn preopen_prefix_is_mount_prefix_when_backend_root() {
    // The most common shape: a backend advertises a single "/" preopen
    // (as ZeroFS's guest does today). The mux should surface that as
    // "/a" or "/b" so std::fs picks the mount point cleanly.
    assert_eq!(prefix_preopen(ProviderTag::A, "/"), "/a");
    assert_eq!(prefix_preopen(ProviderTag::B, "/"), "/b");
}

#[test]
fn preopen_prefix_is_stable_under_iteration() {
    // Idempotence: repeated calls should not accumulate segments.
    let one = prefix_preopen(ProviderTag::A, "/data");
    let two = prefix_preopen(ProviderTag::A, "/data");
    assert_eq!(one, two);
    assert_eq!(one, "/a/data");
}

#[test]
#[ignore = "requires wac-composed mux over two adapter backends; see README"]
fn end_to_end_smoke_two_backends() {
    // Skip-if-missing pattern: this test is meant to be flipped from
    // #[ignore] once we have:
    //   1. crates/fs-mux/tests/fixtures/backend-a.wasm   (stub adapter)
    //   2. crates/fs-mux/tests/fixtures/backend-b.wasm   (stub adapter)
    //   3. `wac compose` output for the two-backend graph.
    //
    // The intended body: instantiate the composed component in wasmtime,
    // call preopens.get-directories(), verify BOTH "/a" and "/b" are
    // present, open a file under each, write "hello-a" / "hello-b", read
    // back, assert values don't cross-contaminate.
    unimplemented!("see README composition recipe");
}
