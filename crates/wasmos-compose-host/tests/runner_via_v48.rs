//! End-to-end runner: instantiate the
//! `guest-demo-compose-via-wrapper` fixture in the LTS wasmtime
//! runtime adapter (v48) with `HostSysComposeEmit` installed,
//! call the fixture's `run` export, and characterize what the
//! guest sees on the `sys:compose/emit::compose` call path.
//!
//! # Why this test lives here
//!
//! This is the runtime companion to
//! `examples/guest-demo-compose-via-wrapper/tests/fixture_shape.rs`
//! (the drift-guard). That test proves the built wasm HAS the
//! two sys:compose imports at its component boundary. This test
//! proves those imports RESOLVE against `HostSysComposeEmit`
//! (and the runtime's built-in trap-stub for the still-unwired
//! `sys:compose/plan@1.0.0` interface) so the fixture is
//! reachable from a real wasmos-runtime host.
//!
//! # Skip-if-missing
//!
//! The fixture wasm is built out-of-band by
//! `cargo build --target wasm32-wasip2 -p
//! guest-demo-compose-via-wrapper`. When it hasn't been built
//! (a fresh checkout, `cargo test` on the workspace default
//! target), this test prints the build recipe on stderr and
//! returns cleanly — same skip pattern the `fixture_shape.rs`
//! guard uses so `cargo test --workspace` stays green.
//!
//! # What the fixture returns
//!
//! The fixture's `run()` walks a three-step ladder — every
//! step now round-trips a real WIT record through the
//! abstraction layer (no CBOR-bytes shim on either interface):
//!
//!   1. `wasmos_compose_guest::compute_digest(&plan)` — dispatches
//!      to `sys:compose/plan.compute-digest`. [`HostSysComposePlan`]
//!      lifts the guest's `plan-v1` record into [`wasmos_compose_host::PlanV1Wire`]
//!      via `WitBridge`, delegates to `wasmos_compose::PlanV1::compute_digest`,
//!      returns a 32-byte SHA-256 to the guest.
//!   2. `wasmos_compose_guest::check_cache(&digest)` — dispatches
//!      to `sys:compose/emit.check-cache`. The `InMemoryArtifactCache`
//!      backing [`HostSysComposeEmit`] is fresh (empty), so this
//!      returns `None`. The fixture proceeds to step 3.
//!   3. `wasmos_compose_guest::compose(&plan)` — dispatches to
//!      `sys:compose/emit.compose`. [`HostSysComposeEmit`] lifts
//!      the guest's `plan-v1` record into `PlanV1Wire` (same wire
//!      mirror the plan handler uses) and hands the native
//!      [`wasmos_compose::PlanV1`] equivalent to
//!      [`wasmos_compose::compose`]. The fixture's `empty_plan`
//!      has an empty-bytes digest on its root component; the
//!      handler's in-memory blob store has no entry for it, so
//!      the composer returns `ErrorCode::EmitMissingBlob`. That
//!      WIT `error` variant round-trips back into the guest as a
//!      `Result::Err(...)` and the fixture returns `-3`.
//!
//! The `-3` sentinel is now a real `EmitMissingBlob` propagation
//! through the full pipeline — no marshalling shim, no wire
//! mismatch. Proof that both handlers work end-to-end against
//! the fixture's WIT-lowered plan-v1 records.
//!
//! # Advancing the assertion
//!
//! To make the fixture return a positive digest length (32 for
//! SHA-256), a caller would extend the fixture with a
//! non-empty root component whose declared digest matches a
//! blob the handler's blob provider knows about — the same
//! shape `crates/wasmos-compose-host/src/lib.rs`'s
//! `compose_happy_path_returns_result_and_populates_cache`
//! test uses. Not done here because the fixture is
//! deliberately minimal (`empty_plan`); a real workload builds
//! a plan whose root digest is known ahead of instantiation.

use std::path::{Path, PathBuf};

use bytes::Bytes;
use wasmos_compose_host::{HostSysComposeEmit, HostSysComposePlan, InMemoryArtifactCache};
use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, HostImports, Runtime, RuntimeConfig, Value,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

fn fixture_wasm_path() -> PathBuf {
    // From `crates/wasmos-compose-host/tests/` up to the
    // workspace root, then into the wasm32-wasip2 target tree.
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    for profile in ["debug", "release"] {
        let p = workspace_root
            .join("target")
            .join("wasm32-wasip2")
            .join(profile)
            .join("guest_demo_compose_via_wrapper.wasm");
        if p.exists() {
            return p;
        }
    }
    workspace_root
        .join("target")
        .join("wasm32-wasip2")
        .join("debug")
        .join("guest_demo_compose_via_wrapper.wasm")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fixture_instantiates_and_runs_under_v48_with_compose_host_installed() {
    let path = fixture_wasm_path();
    if !path.exists() {
        eprintln!(
            "skipping runner_via_v48: build the fixture first with \
             `cargo build --target wasm32-wasip2 -p guest-demo-compose-via-wrapper`"
        );
        return;
    }

    let bytes = std::fs::read(&path).expect("read fixture wasm");
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: Bytes::from(bytes),
                name: Some("guest-demo-compose-via-wrapper".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile fixture");

    // Install real handlers for both sys:compose interfaces the
    // fixture imports. `HostSysComposePlan` wraps the native
    // `PlanV1` codec; `HostSysComposeEmit` wraps the composer.
    // The fixture's first two steps (compute_digest, check_cache)
    // round-trip cleanly through these; step 3 (compose) trips
    // the CBOR-bytes shim shape at the emit handler boundary and
    // returns `-3` — the last open gap this slice documents in
    // its module header.
    let blobs: std::collections::HashMap<Vec<u8>, Vec<u8>> = std::collections::HashMap::new();
    let cache = InMemoryArtifactCache::default();
    let imports = HostSysComposePlan::new()
        .install_on(HostImports::new());
    let imports = HostSysComposeEmit::new(blobs, cache).install_on(imports);

    let mut instance = runtime
        .instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(WasiEnvironment::sandboxed())
                .with_host_imports(imports),
        )
        .await
        .expect("instantiate fixture");

    let results = instance
        .call_export("run", &[])
        .await
        .expect("call run — should NOT trap under permissive-instantiate policy");

    // Fixture returns s32. Expected: `-3` — steps 1 (compute_digest
    // via HostSysComposePlan) and 2 (check_cache) succeed, then
    // step 3 (compose) fails cleanly with EmitMissingBlob because
    // the empty_plan's empty-bytes root digest has no matching
    // blob in the in-memory provider. That WIT error rides back
    // to the guest as Result::Err, and the wrapper's `Err(_)`
    // branch returns -3. See the module header for the full
    // step-by-step contract.
    match results.as_slice() {
        [Value::S32(sentinel)] => {
            assert_eq!(
                *sentinel, -3,
                "expected the compose-error sentinel (-3) — \
                 EmitMissingBlob from the composer surfacing through \
                 the WIT error variant. Values other than -3 mean \
                 either an earlier step broke (-1: plan handler \
                 broke on compute_digest, -2: cache leaked state) \
                 or compose unexpectedly succeeded (positive digest \
                 length — the fixture would need to populate the \
                 blob store for that)."
            );
        }
        other => panic!("unexpected run() shape: {other:?}"),
    }
}
