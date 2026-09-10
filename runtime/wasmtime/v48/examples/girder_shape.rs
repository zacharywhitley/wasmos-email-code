//! Runnable demonstration of the composite girder-shape usage of the
//! wasmos runtime abstraction (ADR-0029 Phase 6.5.d).
//!
//! Run with:
//!
//!     cargo run -p wasmos-runtime-wasmtime-v48 --example girder_shape
//!
//! This is the executable form of the "Full girder-shape composite,
//! wasmos version" snippet in
//! `docs/design/runtime-abstraction/phase-6-5-girder-migration-guide.md`.
//! It:
//!
//!   1. Builds a `RuntimeConfig` that declares every capability the
//!      girder-shape workload needs, and constructs a `WasmtimeV48Runtime`
//!      from it.
//!   2. Allocates a one-page shared memory (the TVM data region
//!      analogue).
//!   3. Compiles a core-Wasm module inline (via WAT) that imports
//!      both a shared memory + a host fn, and exports a job entry
//!      point.
//!   4. Registers a `CoreImportFn` for the host fn — captures each
//!      invocation into a shared `Vec`.
//!   5. Instantiates the module with both the shared memory and the
//!      core-import wired in, then calls the exported job function.
//!   6. Post-run: verifies the direct-call return value, that the
//!      host observed the guest's shared-memory write, and that the
//!      host-fn capture recorded exactly one call.
//!
//! Every step names ONLY types from `wasmos_runtime_api` +
//! `wasmos_runtime_wasmtime_v48`. No `wasmtime::` type appears in
//! consumer-facing code — that's the point of the abstraction.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use wasmos_runtime_api::capability::well_known::{
    WASM_COMPONENT_MODEL, WASM_THREADS, WASMOS_ASYNC, WASMOS_SHARED_MEMORY,
};
use wasmos_runtime_api::component::ComponentSource;
use wasmos_runtime_api::shared_memory::SharedMemoryDescriptor;
use wasmos_runtime_api::{
    CoreImportFn, CoreImports, CoreValue, ExecutionContext, Runtime, RuntimeCapabilities,
    RuntimeConfig, RuntimeError, RuntimeResult,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// The girder-shape composite module in inline WAT.
///
/// Same shape as the `fixtures::girder_shape_composite_module()`
/// fixture the conformance suite uses — kept here as a self-contained
/// literal so this example needs no test-only workspace deps.
const GIRDER_SHAPE_WAT: &str = r#"
    (module
      (import "env" "mem" (memory 1 1 shared))
      (import "env" "notify" (func $notify (param i32) (param i32)))
      (func (export "process") (param $val i32) (result i32)
        ;; write low byte of $val at shared-mem offset 0
        i32.const 0
        local.get $val
        i32.store8
        ;; call env.notify(0, 1) so the host observes
        i32.const 0
        i32.const 1
        call $notify
        ;; return $val * 2
        local.get $val
        i32.const 2
        i32.mul))
"#;

/// A `CoreImportFn` that records each `env.notify(offset, len)` call
/// into a shared `Vec` so the driver can inspect the log after the
/// guest returns. Same shape as the conformance check's inline
/// `NotifyCapture` — hoisted to a named type here so the flow reads
/// linearly.
#[derive(Clone, Default)]
struct NotifyCapture {
    calls: Arc<Mutex<Vec<(i32, i32)>>>,
}

#[async_trait]
impl CoreImportFn for NotifyCapture {
    async fn call(
        &self,
        _ctx: &mut wasmos_runtime_api::CoreImportContext<'_>,
        args: Vec<CoreValue>,
    ) -> RuntimeResult<Vec<CoreValue>> {
        match args.as_slice() {
            [CoreValue::I32(offset), CoreValue::I32(len)] => {
                self.calls.lock().unwrap().push((*offset, *len));
                Ok(vec![])
            }
            other => Err(RuntimeError::msg(format!(
                "notify: expected [I32(_), I32(_)], got {other:?}"
            ))),
        }
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Runtime with required-capability declaration. If a future
    //    adapter drops one of these, construction fails at once with
    //    RuntimeError::CapabilityUnavailable naming what's missing —
    //    the girder-team-facing signal that a runtime bump would
    //    break something.
    let required = RuntimeCapabilities::from_iter([
        WASM_COMPONENT_MODEL,
        WASM_THREADS,
        WASMOS_SHARED_MEMORY,
        WASMOS_ASYNC,
    ]);
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig {
        required_capabilities: Some(required),
        ..Default::default()
    })?;
    println!(
        "runtime: adapter={} impl={} v{}",
        runtime.metadata().adapter,
        runtime.metadata().implementation,
        runtime.metadata().implementation_version,
    );

    // 2. Allocate the TVM shared region.
    let mem = runtime
        .create_shared_memory(SharedMemoryDescriptor::new(1, 1))
        .await?;
    println!(
        "shared memory: {} pages = {} bytes",
        mem.size_pages(),
        mem.data_size_bytes()
    );

    // 3. Compile the core module inline via WAT. `wat::parse_str`
    //    lives in a dev-dep for tests; in a real girder deployment
    //    the bytes come from an artifact store — same
    //    ComponentSource::Bytes path.
    let bytes = wat::parse_str(GIRDER_SHAPE_WAT)?;
    let module = runtime
        .compile_module(
            ComponentSource::Bytes {
                bytes: bytes.into(),
                name: Some("girder-shape-example".into()),
            },
            Default::default(),
        )
        .await?;

    // 4. Set up the host-side notify capture.
    let capture = NotifyCapture::default();
    let capture_view = capture.clone(); // post-run inspection handle

    // 5. Instantiate. Note the two-handle pattern for the shared
    //    memory: the original moves into the ExecutionContext (gets
    //    installed on the linker); we hold `host_view` for
    //    post-instantiate byte access. Both point at the same Arc-
    //    backed allocation.
    let host_view = mem.clone_handle();
    let ctx = ExecutionContext::new()
        .with_shared_memory_import("env", "mem", mem)
        .with_core_imports(CoreImports::new().register("env", "notify", Arc::new(capture)));
    let mut instance = runtime.instantiate_module(&module, ctx).await?;
    println!("instantiated: {}", instance.name());

    // Call the guest job.
    let out = instance
        .call_function("process", &[CoreValue::I32(21)])
        .await?;
    println!("process(21) -> {out:?}");

    // 6. Verify each of the three primitive paths fired.
    //    (a) direct-call return value.
    let ok_return = matches!(out.as_slice(), [CoreValue::I32(42)]);
    //    (b) guest→host shared-memory write.
    let host_byte = host_view.read(0, 1)?;
    let ok_shared = host_byte == vec![21];
    //    (c) host-fn import invocation.
    let calls = capture_view.calls.lock().unwrap().clone();
    let ok_import = calls == vec![(0i32, 1i32)];

    println!("  (a) direct-call returns [I32(42)]:    {ok_return}");
    println!("  (b) host reads guest-written byte 21: {ok_shared} (got {host_byte:?})");
    println!("  (c) env.notify saw one call (0, 1):   {ok_import} (log = {calls:?})");

    if ok_return && ok_shared && ok_import {
        println!("ALL PRIMITIVES COMPOSED CORRECTLY — girder-shape ready");
        Ok(())
    } else {
        // Non-zero exit via a boxed error so the shell surfaces
        // failure clearly — same signal `cargo run` gives on any
        // panic, but with a specific message.
        Err(
            "girder-shape composite check failed — see per-primitive lines above"
                .to_string()
                .into(),
        )
    }
}
