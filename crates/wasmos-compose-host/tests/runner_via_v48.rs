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
//! The fixture's `run()` walks a three-step ladder:
//!
//!   1. `wasmos_compose_guest::compute_digest(&plan)` —
//!      dispatches to `sys:compose/plan.compute-digest`. There
//!      is no host handler for this interface yet — the wasmtime
//!      adapter installs a trap-stub in its place (the same
//!      permissive-instantiate policy the `host_imports` test
//!      in `runtime/wasmtime/v48/tests/` exercises). The stub
//!      traps at call time, so from the guest's perspective
//!      `compute_digest` returns `Err(...)` and `run()` short-
//!      circuits to `-1`.
//!   2. Skipped (only reached on step-1 success).
//!   3. Skipped (only reached on steps 1+2 success).
//!
//! So the assertion here is: the fixture reaches step 1 without
//! trapping at instantiate time, and returns the -1 sentinel
//! from the guest-side wrapper's error path. That's the proof
//! the wrapper's `sys:compose/plan.compute-digest` extern
//! reached the runtime and got a normal WIT `error` back — the
//! wire-through we care about at this slice.
//!
//! # What lands next
//!
//! A `HostSysComposePlan` handler (parallel to
//! `HostSysComposeEmit`) so step 1 succeeds and the fixture
//! progresses into `compose`. That's a separate slice — the
//! plan interface's `compute-digest` verb is pure
//! `PlanV1::compute_digest`, no cache / blob-store seams; the
//! same CBOR-bytes shim shape the emit handler uses today
//! ports directly.

use std::path::{Path, PathBuf};

use bytes::Bytes;
use wasmos_compose_host::{HostSysComposeEmit, InMemoryArtifactCache};
use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, HostCallContext, HostImports, Runtime, RuntimeConfig,
    RuntimeResult, SyncHostCall, Value,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// Stub satisfier for `sys:compose/plan@1.0.0` — makes the
/// wasmtime linker happy that the instance is registered so
/// the fixture instantiates. Every method returns the
/// `not-implemented` WIT error record; the fixture's guest-side
/// wrapper then propagates that to its `-1` sentinel branch.
///
/// A real `HostSysComposePlan` handler (parallel to
/// `HostSysComposeEmit`) is a follow-up slice — the four plan
/// verbs (`serialize`, `deserialize`, `validate`,
/// `compute-digest`) all forward to `wasmos_compose::PlanV1`'s
/// codec + validator. That handler shapes the CBOR-bytes shim
/// the same way `HostSysComposeEmit::compose` does today
/// (documented at `crates/wasmos-compose-host/src/lib.rs:330`).
struct NotImplementedPlanStub;

impl SyncHostCall for NotImplementedPlanStub {
    fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // Every sys:compose/plan verb returns
        // `result<T, error>` — an Err payload of the shared
        // `sys:compose/types::error` record marshals to the
        // Value shape below. Every T (list<u8>, plan-v1, _) is
        // omitted (Err arm), so the same value shape covers
        // all four methods without per-method casing.
        Ok(vec![Value::Result(Err(Some(Box::new(Value::Record(vec![
            (
                "code".to_string(),
                Value::Variant {
                    discriminant: "not-implemented".to_string(),
                    payload: None,
                },
            ),
            (
                "message".to_string(),
                Value::String("sys:compose/plan stub — real handler not wired yet".to_string()),
            ),
            ("context".to_string(), Value::Option(None)),
        ])))))])
    }
}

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

    // Install `HostSysComposeEmit` under sys:compose/emit@1.0.0 +
    // a `not-implemented` stub under sys:compose/plan@1.0.0. The
    // adapter satisfies the fixture's two instance imports; the
    // fixture's `compute_digest` call receives the stub's Err back
    // and short-circuits `run()` to `-1` via the wrapper's
    // Result-Err path.
    let blobs: std::collections::HashMap<Vec<u8>, Vec<u8>> = std::collections::HashMap::new();
    let cache = InMemoryArtifactCache::default();
    let emit_handler = HostSysComposeEmit::new(blobs, cache);
    let imports = emit_handler
        .install_on(HostImports::new())
        .register_sync("sys:compose/plan@1.0.0", NotImplementedPlanStub);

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

    // Fixture returns s32; the wrapper's compute_digest failure
    // maps to -1 (see `examples/guest-demo-compose-via-wrapper/
    // src/lib.rs`).
    match results.as_slice() {
        [Value::S32(sentinel)] => {
            assert_eq!(
                *sentinel, -1,
                "expected the compute-digest error path sentinel (-1) — \
                 either the wrapper's `compute_digest` extern is not \
                 reaching a trap-stub, or `HostSysComposePlan` has \
                 landed and the fixture progressed past step 1 (in \
                 which case this test needs to advance too)"
            );
        }
        other => panic!("unexpected run() shape: {other:?}"),
    }
}
