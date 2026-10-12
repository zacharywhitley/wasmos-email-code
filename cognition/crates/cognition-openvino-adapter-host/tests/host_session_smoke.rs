//! End-to-end smoke: exercise the ADR-0029 abstraction-side
//! `OpenVinoRuntimeHost::call` dispatch against a real ONNX
//! fixture without instantiating any wasm.  Mirror of the
//! `inflect_tvm_kernel` + `wasmos_host_primitives::onnx` smoke
//! style — build the handler, synthesize a `HostCallContext`,
//! dispatch via the `SyncHostCall::call` surface, parse the
//! `Value` round-trip.
//!
//! Migrated 2026-10-12 off the retired `runtime::HostSession`
//! trait + `wasmtime::component::ResourceTable` + `OpenVinoSession`
//! resource type (all shelved in Slice 2B of the cognition ADR-0029
//! arc) onto the new `OpenVinoRuntimeHost` + `SyncHostCall::call`
//! surface.
//!
//! ```text
//! cargo test -p cognition-openvino-adapter-host \
//!     --test host_session_smoke -- --ignored --nocapture
//! ```

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use cognition_openvino_adapter_host::{OpenVinoRuntimeHost, INTERFACE_NAME};
use wasmos_runtime_api::{HostCallContext, HostCallCtxImpl, RuntimeError, RuntimeResult, SyncHostCall, Value};

fn fixture_path() -> PathBuf {
    if let Ok(p) = std::env::var("COGNITION_OPENVINO_HOST_TEST_ONNX") {
        return PathBuf::from(p);
    }
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir).join("../../web/public/models/inflect-nano/encoder.onnx")
}

/// Ctx that mints synthetic (store_id, handle_id) → rep mappings,
/// mirroring `runtime/api/tests/host_iface_resource.rs`.
#[derive(Default)]
struct StubCtxState {
    reps: HashMap<(u64, u64), u32>,
    next_handle: u64,
}

struct StubCtx {
    state: Arc<Mutex<StubCtxState>>,
}

impl HostCallCtxImpl for StubCtx {
    fn new_host_resource(
        &mut self,
        _iface: &str,
        _res: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        let mut s = self.state.lock().unwrap();
        let handle_id = s.next_handle;
        s.next_handle += 1;
        let store_id = 0xCAFEu64;
        s.reps.insert((store_id, handle_id), rep);
        Ok(Value::Resource { store_id, handle_id })
    }
    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        let Value::Resource { store_id, handle_id } = value else {
            return Err(RuntimeError::msg(format!(
                "stub resource_rep: expected Value::Resource, got {value:?}"
            )));
        };
        let s = self.state.lock().unwrap();
        s.reps.get(&(*store_id, *handle_id)).copied().ok_or_else(|| {
            RuntimeError::msg(format!(
                "stub resource_rep: no rep for (store_id={store_id}, handle_id={handle_id})"
            ))
        })
    }
}

fn ctx<'a>(state: &Arc<Mutex<StubCtxState>>) -> HostCallContext<'a> {
    let boxed: &'a mut StubCtx = Box::leak(Box::new(StubCtx {
        state: Arc::clone(state),
    }));
    HostCallContext::new(boxed)
}

#[test]
#[ignore = "needs OpenVINO installed + inflect-nano fixture"]
fn openvino_host_dispatch_round_trip() {
    let bytes = std::fs::read(fixture_path()).expect("read fixture");

    let handler = OpenVinoRuntimeHost::new();
    assert_eq!(INTERFACE_NAME, "host:openvino-runtime/runtime@0.1.0");
    let state = Arc::new(Mutex::new(StubCtxState::default()));
    let mut c = ctx(&state);

    // [static]session.load(model-bytes, device-hint)
    let model_bytes_val: Vec<Value> =
        bytes.iter().map(|b| Value::U8(*b)).collect();
    let out = handler
        .call(
            &mut c,
            "[static]session.load",
            vec![Value::List(model_bytes_val), Value::String("CPU".into())],
        )
        .expect("dispatch should not trap");

    // Expected shape: Value::Result(Ok(Some(Value::Resource {..})))
    let session_val: Value = match out.as_slice() {
        [v] => v.clone(),
        other => panic!("expected 1 return, got {other:?}"),
    };
    let session_resource = match session_val {
        Value::Result(Ok(Some(inner))) => *inner,
        other => panic!("expected Result(Ok(Some(Resource))), got {other:?}"),
    };

    // [method]session.input-names(self)
    let out = handler
        .call(
            &mut c,
            "[method]session.input-names",
            vec![session_resource.clone()],
        )
        .expect("dispatch should not trap");
    let Value::List(input_names) = out.into_iter().next().unwrap() else {
        panic!("expected list of input names");
    };
    assert!(!input_names.is_empty(), "encoder must declare at least one input");
    println!("[host-smoke] input count = {}", input_names.len());

    // [resource-drop]session releases the C-side handles.
    let _ = handler
        .on_resource_drop(
            &mut c,
            "session",
            match &session_resource {
                Value::Resource { .. } => 0,
                _ => panic!(),
            },
        )
        .expect("drop should succeed");
    println!("[host-smoke] round trip OK");
}
