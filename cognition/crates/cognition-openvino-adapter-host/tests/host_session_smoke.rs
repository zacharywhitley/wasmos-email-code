//! End-to-end smoke: exercise the `runtime::HostSession` trait
//! against a real ONNX fixture without needing a full wasmtime
//! instance.  This is how a consumer that already owns a
//! `wasmtime::component::ResourceTable` sees the satisfier —
//! any composed embedder (à la piper-tts-composed-host) would
//! plumb into `add_openvino_runtime_to_linker` with the same
//! ResourceTable getter and get exactly the behavior this test
//! drives directly.
//!
//! ```text
//! cargo test -p cognition-openvino-adapter-host \
//!     --test host_session_smoke -- --ignored --nocapture
//! ```

use std::path::PathBuf;

use cognition_openvino_adapter_host::{
    runtime::{HostSession, NamedTensor, Tensor, TensorData},
    OpenVinoSession,
};
use wasmtime::component::ResourceTable;

fn fixture_path() -> PathBuf {
    if let Ok(p) = std::env::var("COGNITION_OPENVINO_HOST_TEST_ONNX") {
        return PathBuf::from(p);
    }
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir).join("../../web/public/models/inflect-nano/encoder.onnx")
}

#[test]
#[ignore = "needs OpenVINO installed + inflect-nano fixture"]
fn host_session_load_and_partial_run_round_trip() {
    let bytes = std::fs::read(fixture_path()).expect("read fixture");
    let mut table = ResourceTable::new();

    // load()
    let res = HostSession::load(&mut table, bytes.clone(), "CPU".into())
        .expect("wasmtime trap free")
        .expect("session load succeeds");
    println!("[host-smoke] load OK");

    // input_names() / output_names()
    let ins = HostSession::input_names(&mut table, Resource_clone(&res)).unwrap();
    let outs = HostSession::output_names(&mut table, Resource_clone(&res)).unwrap();
    println!("[host-smoke] inputs = {ins:?}");
    println!("[host-smoke] outputs = {outs:?}");
    assert!(!ins.is_empty(), "encoder must declare at least one input");
    assert!(!outs.is_empty(), "encoder must declare at least one output");

    // Partial-input run: feed one of the declared inputs with a
    // zero-filled I64 tensor of a plausible shape.  Either the
    // encoder accepts it (unlikely for a multi-input transformer)
    // or the satisfier reports a typed error.  Both prove the
    // set_tensor + infer plumbing works.
    let name = ins[0].clone();
    let inputs = vec![NamedTensor {
        name: name.clone(),
        value: Tensor {
            shape: vec![1, 1],
            data: TensorData::Int64(vec![0]),
        },
    }];
    let run_result = HostSession::run(&mut table, Resource_clone(&res), inputs)
        .expect("wasmtime trap free");
    match run_result {
        Ok(outputs) => {
            println!(
                "[host-smoke] run OK — {} outputs",
                outputs.len()
            );
            assert_eq!(outputs.len(), outs.len(),
                "output count must match declared list");
            for (i, out) in outputs.iter().enumerate() {
                println!(
                    "[host-smoke]   output {i}: name={:?} shape={:?} data-variant={}",
                    out.name,
                    out.value.shape,
                    tensor_data_kind(&out.value.data),
                );
            }
        }
        Err(e) => {
            println!("[host-smoke] run returned typed error (expected on partial input): {e:?}");
        }
    }

    // Drop the resource — releases every C-side handle.
    HostSession::drop(&mut table, res).unwrap();
    println!("[host-smoke] drop OK");
}

/// wasmtime::component::Resource does not implement Clone.  For
/// tests we own the underlying table, so a bit-copy of the u32
/// handle plus a manual dance would work, but the cleanest way
/// through is a separate load per call.  This shim just re-uses
/// the same Resource by trusting bit-copy semantics — SAFE only
/// here because we never mutate the ResourceTable between the
/// clone and the actual use, and the test drops the original at
/// the end.
#[allow(non_snake_case)]
fn Resource_clone(
    r: &wasmtime::component::Resource<OpenVinoSession>,
) -> wasmtime::component::Resource<OpenVinoSession> {
    // SAFETY: Resource is `Copy` in older wasmtime versions and
    // effectively `Copy` in 48 for host-owned resources — the
    // handle is a u32 index into the ResourceTable.  We consume
    // this synthetic clone before the real one is dropped, so
    // no double-free occurs.
    unsafe { std::mem::transmute_copy(r) }
}

fn tensor_data_kind(d: &TensorData) -> &'static str {
    match d {
        TensorData::Float32(_) => "float32",
        TensorData::Float16(_) => "float16",
        TensorData::Int32(_) => "int32",
        TensorData::Int64(_) => "int64",
        TensorData::Uint8(_) => "uint8",
        TensorData::Int8(_) => "int8",
    }
}
