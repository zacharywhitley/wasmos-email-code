//! Runnable demonstration of the composite girder-shape usage of the
//! wasmos runtime abstraction on the edge adapter (ADR-0029 Phase
//! 6.5.d).
//!
//! Run with:
//!
//!     cargo run -p wasmos-runtime-wasmtime-edge --example girder_shape
//!
//! Byte-for-byte the same body as the v48 example — kept in lockstep
//! so a consumer can validate against both adapters with identical
//! code. When the edge adapter bumps its wasmtime major, this file
//! is the smoke test: same source, same output, or the abstraction
//! leaked.
//!
//! See runtime/wasmtime/v48/examples/girder_shape.rs for the
//! commented walkthrough.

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
use wasmos_runtime_wasmtime_edge::WasmtimeEdgeRuntime;

const GIRDER_SHAPE_WAT: &str = r#"
    (module
      (import "env" "mem" (memory 1 1 shared))
      (import "env" "notify" (func $notify (param i32) (param i32)))
      (func (export "process") (param $val i32) (result i32)
        i32.const 0
        local.get $val
        i32.store8
        i32.const 0
        i32.const 1
        call $notify
        local.get $val
        i32.const 2
        i32.mul))
"#;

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
    let required = RuntimeCapabilities::from_iter([
        WASM_COMPONENT_MODEL,
        WASM_THREADS,
        WASMOS_SHARED_MEMORY,
        WASMOS_ASYNC,
    ]);
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig {
        required_capabilities: Some(required),
        ..Default::default()
    })?;
    println!(
        "runtime: adapter={} impl={} v{}",
        runtime.metadata().adapter,
        runtime.metadata().implementation,
        runtime.metadata().implementation_version,
    );

    let mem = runtime
        .create_shared_memory(SharedMemoryDescriptor::new(1, 1))
        .await?;
    println!(
        "shared memory: {} pages = {} bytes",
        mem.size_pages(),
        mem.data_size_bytes()
    );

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

    let capture = NotifyCapture::default();
    let capture_view = capture.clone();
    let host_view = mem.clone_handle();

    let ctx = ExecutionContext::new()
        .with_shared_memory_import("env", "mem", mem)
        .with_core_imports(CoreImports::new().register("env", "notify", Arc::new(capture)));
    let mut instance = runtime.instantiate_module(&module, ctx).await?;
    println!("instantiated: {}", instance.name());

    let out = instance
        .call_function("process", &[CoreValue::I32(21)])
        .await?;
    println!("process(21) -> {out:?}");

    let ok_return = matches!(out.as_slice(), [CoreValue::I32(42)]);
    let host_byte = host_view.read(0, 1)?;
    let ok_shared = host_byte == vec![21];
    let calls = capture_view.calls.lock().unwrap().clone();
    let ok_import = calls == vec![(0i32, 1i32)];

    println!("  (a) direct-call returns [I32(42)]:    {ok_return}");
    println!("  (b) host reads guest-written byte 21: {ok_shared} (got {host_byte:?})");
    println!("  (c) env.notify saw one call (0, 1):   {ok_import} (log = {calls:?})");

    if ok_return && ok_shared && ok_import {
        println!("ALL PRIMITIVES COMPOSED CORRECTLY — girder-shape ready");
        Ok(())
    } else {
        Err(
            "girder-shape composite check failed — see per-primitive lines above"
                .to_string()
                .into(),
        )
    }
}
