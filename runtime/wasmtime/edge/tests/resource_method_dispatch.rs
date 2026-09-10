//! Phase 6.2.b experiment — does the wasmos-runtime-api HostImports
//! surface handle a WIT interface that declares a `resource` type +
//! methods on it (alongside free functions)?
//!
//! This is the critical unknown for the datalink-dynlink migration
//! (ADR-0029 Phase 6.2). The `compose:dynlink/linker@0.1.0` interface
//! has this shape:
//!
//! ```text
//! interface linker {
//!     resource instance {
//!         invoke: func(method: string, payload: list<u8>) -> result<list<u8>, error>;
//!     }
//!     resolve-by-id: func(id: string) -> result<instance, error>;
//!     resolve-by-digest: func(d: digest) -> result<instance, error>;
//! }
//! ```
//!
//! At the wasmtime linker level this maps to:
//!   - `[method]instance.invoke` — a func_new_async
//!   - `[drop]instance` — a func_new_async
//!   - `resolve-by-id` — a func_new_async
//!   - `resolve-by-digest` — a func_new_async
//!   - `instance` — a `LinkerInstance::resource(...)` declaration
//!     with a `ResourceType` + destructor
//!
//! The current adapter's `wire_host_imports` iterates
//! `iface.exports(engine)` and installs a `func_new_async` per
//! `ComponentFunc` — skipping `Resource(ResourceType)` items. So
//! resource TYPE registration is NOT done by the current adapter.
//! This test empirically confirms what happens at instantiate time.
//!
//! ## What we learn from the outcome
//!
//! - **Instantiate succeeds** → the current adapter can serve the
//!   datalink-dynlink shape as-is; the HostCall implementer just
//!   needs to know the `[method]<res>.<name>` naming convention.
//!   The rewrite path is simpler.
//!
//! - **Instantiate fails with a "missing resource type" error** →
//!   the adapter needs to grow support for declaring resource types
//!   at HostImports registration time (a new HostImports::register_resource
//!   API or similar). Phase 6.2.b needs one more landing before 6.2.c
//!   can start.
//!
//! Skips cleanly if the datalink-dynlink fixture is unavailable — this
//! is opt-in experimental verification, not a hard requirement.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, HostCall, HostImports, Runtime, RuntimeConfig,
    RuntimeResult, Value, WasiEnvironment,
};
use wasmos_runtime_wasmtime_edge::WasmtimeEdgeRuntime;

fn deep_harness_path() -> PathBuf {
    // Sibling checkout convention: ~/git/datalink/... is a peer repo
    // to ~/git/wasmos/. If the checkout is missing, the test skips.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../datalink/crates/datalink-dynlink/tests/fixtures/deep-harness.wasm")
}

struct StubBackend;

#[async_trait]
impl HostCall for StubBackend {
    async fn call(
        &self,
        _ctx: &mut wasmos_runtime_api::HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // Log the method name + args shape — we want to see what
        // wasmtime's linker dispatches through here. This will fire
        // per guest call at runtime; at instantiate time we don't
        // expect any dispatch — instantiate only wires the linker.
        eprintln!(
            "[stub-backend] method = {method:?}; arg count = {}",
            args.len()
        );
        // Return an empty result — the guest is unlikely to actually
        // call in this instantiate-only smoke test, but if it does,
        // return something plausible.
        Ok(vec![])
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compose_dynlink_linker_instantiate_via_hostimports() {
    let path = deep_harness_path();
    if !path.exists() {
        eprintln!(
            "[skip] {} not present; skipping resource-method dispatch experiment",
            path.display()
        );
        return;
    }

    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default())
        .expect("engine construction should succeed");

    let bytes = Bytes::from(std::fs::read(&path).expect("read deep-harness.wasm"));
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("deep-harness".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile of deep-harness");

    // Enumerate imports for observation.
    let imports = component.imported_instance_names();
    eprintln!("[fixture] imports {} interfaces:", imports.len());
    for name in &imports {
        eprintln!("  - {name}");
    }

    // Register a HostCall for every non-WASI interface the fixture
    // imports. In practice compose:dynlink/linker is the one we care
    // about; sys:compose/types is a types-only interface (no funcs).
    let mut host_imports = HostImports::new();
    for iface in &imports {
        if !iface.starts_with("wasi:") {
            host_imports = host_imports.register(iface, Arc::new(StubBackend));
        }
    }
    eprintln!(
        "[hostimports] registered handlers for {} interfaces",
        host_imports.len()
    );

    let result = runtime
        .instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(WasiEnvironment::sandboxed())
                .with_host_imports(host_imports),
        )
        .await;

    match result {
        Ok(_instance) => {
            eprintln!(
                "[verdict] instantiate SUCCEEDED — current adapter serves the resource-method shape"
            );
        }
        Err(e) => {
            let msg = e.to_string();
            eprintln!("[verdict] instantiate FAILED: {msg}");
            // Categorise the error so a future reader can decide if
            // the failure is the resource-type gap or something else.
            if msg.contains("resource") || msg.contains("Resource") {
                eprintln!(
                    "  ↳ resource-related error — likely the missing resource-type registration gap"
                );
            } else if msg.contains("import") || msg.contains("Missing") {
                eprintln!("  ↳ generic import error — could be a method name mismatch");
            } else {
                eprintln!("  ↳ other error — investigate");
            }
            // Deliberately do NOT panic — this test is a fact-finder,
            // not a pass/fail gate. The verdict lines above ARE the
            // output; running with `--nocapture` shows them.
        }
    }
}
