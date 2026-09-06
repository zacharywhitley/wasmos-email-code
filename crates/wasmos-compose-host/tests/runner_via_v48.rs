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
//! # The positive-digest companion
//!
//! [`fixture_composes_end_to_end_when_blob_store_carries_root`]
//! (below) is the other side of the same wire-through: the
//! runner builds a minimal `(component)` via `wat`, hashes it,
//! sets `COMPOSE_ROOT_DIGEST=<hex>` in the fixture's WASI env
//! (an override the fixture's `run()` reads and slots into
//! `plan.components[0].digest`), and populates the handler's
//! blob provider with that digest → bytes. `compose` then
//! resolves the blob, verifies the declared digest, hands the
//! bytes to `wasmos_compose::compose`, and returns a real
//! 32-byte SHA-256. Fixture returns `32`.
//!
//! Together the two tests cover the whole error/success axis:
//! one asserts the composer's failure path propagates cleanly
//! (`-3`), the other asserts the happy path all the way to a
//! composed-artifact digest.

use std::path::{Path, PathBuf};

use bytes::Bytes;
use wasmos_compose_host::install_full_sys_compose_surface;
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
    let imports = install_full_sys_compose_surface(
        HostImports::new(),
        blobs,
        wasmos_compose_host::InMemoryArtifactCache::default(),
    );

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

/// Positive-path companion to
/// [`fixture_instantiates_and_runs_under_v48_with_compose_host_installed`].
///
/// Setup:
///
/// 1. Build a minimal `(component)` via `wat::parse_str` — the
///    same shape `wasmos_compose`'s own round-trip tests use.
/// 2. Compute its SHA-256; that becomes the plan's root
///    component's declared digest.
/// 3. Insert `digest → bytes` into the blob HashMap the
///    `HostSysComposeEmit` handler is built with.
/// 4. Pass the hex form of the digest as `COMPOSE_ROOT_DIGEST`
///    in the sandboxed WASI env. The fixture's `run()` reads
///    it and rewrites the plan's root digest before calling
///    `compose`.
///
/// Expected result: fixture returns `32` — the length of a
/// SHA-256 digest, the composed-artifact digest length the
/// wrapper propagates back through the WIT canonical-ABI
/// pipeline. Any other value indicates an unexpected shape at
/// some point in the round-trip.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fixture_composes_end_to_end_when_blob_store_carries_root() {
    use sha2::{Digest as _, Sha256};

    let path = fixture_wasm_path();
    if !path.exists() {
        eprintln!(
            "skipping runner_via_v48 (positive-digest): build the fixture first with \
             `cargo build --target wasm32-wasip2 -p guest-demo-compose-via-wrapper`"
        );
        return;
    }

    let fixture_bytes = std::fs::read(&path).expect("read fixture wasm");

    // The root component the fixture's plan will declare — a
    // minimal component-model artifact. Same fixture pattern
    // `wasmos_compose`'s own round-trip tests use.
    let root_bytes = wat::parse_str("(component)").expect("valid empty component");
    let root_digest = {
        let mut h = Sha256::new();
        h.update(&root_bytes);
        h.finalize().to_vec()
    };
    let root_digest_hex = hex::encode(&root_digest);

    // Populate the blob provider with the root component's bytes
    // keyed by its SHA-256. The composer will look up the digest
    // the fixture declares, verify bytes-vs-digest, then hand
    // them to wac-graph for the (single-node) composition.
    let mut blobs: std::collections::HashMap<Vec<u8>, Vec<u8>> =
        std::collections::HashMap::new();
    blobs.insert(root_digest.clone(), root_bytes.clone());

    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: Bytes::from(fixture_bytes),
                name: Some("guest-demo-compose-via-wrapper".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile fixture");

    let imports = install_full_sys_compose_surface(
        HostImports::new(),
        blobs,
        wasmos_compose_host::InMemoryArtifactCache::default(),
    );

    // Pass the target digest to the fixture via WASI env. The
    // fixture reads `COMPOSE_ROOT_DIGEST` in `run()` and slots
    // the decoded bytes into `plan.components[0].digest`.
    let wasi = WasiEnvironment::sandboxed()
        .with_env("COMPOSE_ROOT_DIGEST", &root_digest_hex);

    let mut instance = runtime
        .instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(wasi)
                .with_host_imports(imports),
        )
        .await
        .expect("instantiate fixture");

    let results = instance
        .call_export("run", &[])
        .await
        .expect("call run");

    match results.as_slice() {
        [Value::S32(sentinel)] => {
            assert_eq!(
                *sentinel, 32,
                "expected the composed-artifact SHA-256 length (32). \
                 Values -1, -2, -3 mean the fixture short-circuited at \
                 compute_digest / check_cache / compose respectively — \
                 any of those indicates the blob-provider path did NOT \
                 wire through to a successful compose."
            );
        }
        other => panic!("unexpected run() shape: {other:?}"),
    }
}

/// End-to-end proof for [`install_sys_compose_matching`] — the
/// adapter-level boot hook that reads a component's imports and
/// installs only the handlers actually needed.
///
/// This test compiles TWO components and runs the matcher against
/// each:
///
///  1. The `guest-demo-compose-via-wrapper` fixture — imports
///     BOTH `sys:compose/plan@1.0.0` AND `sys:compose/emit@1.0.0`
///     via the wrapper rlib. Expected: `installed_plan == true`
///     AND `installed_emit == true`; the returned `HostImports`
///     satisfies both interfaces (full round-trip succeeds).
///  2. A bare `(component)` — imports NOTHING. Expected:
///     `installed_plan == false` AND `installed_emit == false`;
///     the matcher returns `HostImports` unchanged.
///
/// The two together cover the intended axis of the helper:
/// "install exactly what this component needs, nothing more".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_sys_compose_matching_reads_component_imports() {
    use sha2::{Digest as _, Sha256};
    use wasmos_compose_host::{install_sys_compose_matching, InMemoryArtifactCache};

    let path = fixture_wasm_path();
    if !path.exists() {
        eprintln!(
            "skipping install_sys_compose_matching_reads_component_imports: build the fixture first \
             with `cargo build --target wasm32-wasip2 -p guest-demo-compose-via-wrapper`"
        );
        return;
    }

    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");

    // ── Case 1: fixture wasm — imports both sys:compose/*. ──
    let fixture_bytes = std::fs::read(&path).expect("read fixture wasm");
    let root_bytes = wat::parse_str("(component)").expect("valid empty component");
    let root_digest = {
        let mut h = Sha256::new();
        h.update(&root_bytes);
        h.finalize().to_vec()
    };
    let mut blobs: std::collections::HashMap<Vec<u8>, Vec<u8>> =
        std::collections::HashMap::new();
    blobs.insert(root_digest.clone(), root_bytes.clone());

    let full_component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: Bytes::from(fixture_bytes),
                name: Some("full".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile fixture");

    let (imports, report_full) = install_sys_compose_matching(
        HostImports::new(),
        &full_component,
        blobs,
        InMemoryArtifactCache::default(),
    );
    assert!(
        report_full.installed_plan,
        "fixture imports sys:compose/plan@1.0.0 — plan handler should be installed"
    );
    assert!(
        report_full.installed_emit,
        "fixture imports sys:compose/emit@1.0.0 — emit handler should be installed"
    );
    assert!(report_full.any_installed());
    assert!(report_full.full_surface_installed());

    // Sanity: the returned imports actually instantiate the
    // fixture successfully. Pipe the digest through
    // COMPOSE_ROOT_DIGEST like the positive-path test does.
    let root_digest_hex = hex::encode(&root_digest);
    let wasi = WasiEnvironment::sandboxed().with_env("COMPOSE_ROOT_DIGEST", &root_digest_hex);
    let mut instance = runtime
        .instantiate(
            &full_component,
            ExecutionContext::new().with_wasi(wasi).with_host_imports(imports),
        )
        .await
        .expect("instantiate with matcher-produced imports");
    let results = instance.call_export("run", &[]).await.expect("call run");
    match results.as_slice() {
        [Value::S32(32)] => {}
        other => panic!("full-surface run should return 32, got {other:?}"),
    }

    // ── Case 2: bare (component) — no imports. ──
    let bare_bytes = wat::parse_str("(component)").expect("valid empty component");
    let bare_component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: Bytes::from(bare_bytes),
                name: Some("bare".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile bare component");

    let empty_blobs: std::collections::HashMap<Vec<u8>, Vec<u8>> =
        std::collections::HashMap::new();
    let (bare_imports, report_bare) = install_sys_compose_matching(
        HostImports::new(),
        &bare_component,
        empty_blobs,
        InMemoryArtifactCache::default(),
    );
    assert!(!report_bare.installed_plan);
    assert!(!report_bare.installed_emit);
    assert!(!report_bare.any_installed());
    assert!(!report_bare.full_surface_installed());
    assert_eq!(
        bare_imports.len(),
        0,
        "bare (component) imports nothing — matcher must not touch imports"
    );
}
