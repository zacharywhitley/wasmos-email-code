//! §7 item 5 — CoreML delegate smoke test (macOS-only).
//!
//! Mirrors `xnnpack_delegate_smoke.rs` for the CoreML arm. Two shapes:
//!
//! - **`coreml_delegate_on_unpartitioned_pte_is_a_safe_noop`** —
//!   loads `identity.pte` (no CoreML partition) with
//!   `Some(Delegate::Coreml)`, runs it, asserts byte-identical
//!   output. Regression-guards the documented
//!   `LoadBackendOptionsMap` filter-not-switch semantic for the
//!   CoreML arm specifically (its `native/backend_options.rs`
//!   arm and the WIT `delegate` docstring); the identity round
//!   trip must survive the delegate map on a fixture that has
//!   nothing to partition.
//!
//! - **`coreml_delegate_load_path_is_symmetric_on_partitioned_pte`** —
//!   dual-loads `mobilenet_v2_coreml.pte` (genuinely
//!   CoreML-partitioned per `export_mobilenet_v2_coreml.py`, which
//!   threads `CoreMLPartitioner()` through
//!   `to_edge_transform_and_lower`) with `None` vs
//!   `Some(Delegate::Coreml)` and asserts BOTH `HostSession::load`
//!   calls succeed.
//!
//! # Deferrals
//!
//! - **Run-time execution stays deferred** for the same reason as
//!   the XNNPACK sibling: `executorch-sys` 0.12 does not expose a
//!   `coreml` feature and does not statically link the CoreML
//!   backend. Consequently `execute()` on a CoreML-partitioned
//!   subgraph surfaces `Backend CoreMLBackend is not registered`
//!   and returns `NotFound`. The load-side symmetry we DO lock in
//!   is bit-transparent through `build_backend_options` at load
//!   time — the same discipline the XNNPACK smoke covers.
//!
//! - **Platform-gated**: CoreML only exists on Apple platforms. On
//!   non-macOS targets this test skips at compile-target time via
//!   `#[cfg(target_os = "macos")]`. The whole file is a no-op on
//!   Linux / Windows CI — matches the CoreML `.pte` fixture's own
//!   platform assumption.
//!
//! # Skip discipline (macOS runtime)
//!
//! Mirrors `identity_smoke.rs` / `xnnpack_delegate_smoke.rs`:
//! `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` unset OR fixture missing →
//! prints `test skipped:` and returns Ok.

#![cfg(target_os = "macos")]

use std::path::PathBuf;

use wasmtime::component::ResourceTable;

use executorch_runtime_native::{runtime, ExecutorchRuntimeCtx};

fn fixture_dir() -> PathBuf {
    let home = std::env::var("HOME").expect("$HOME must be set");
    PathBuf::from(home).join("git/cognition-models/mobilenet-v2-executorch")
}

fn skip(reason: &str) {
    eprintln!("test skipped: {reason}");
}

fn env_ready() -> bool {
    if std::env::var_os("EXECUTORCH_RS_EXECUTORCH_LIB_DIR").is_none() {
        skip(
            "EXECUTORCH_RS_EXECUTORCH_LIB_DIR is not set — set it to your \
             ExecuTorch cmake-out root to enable the ExecuTorch-linked \
             integration tests.",
        );
        return false;
    }
    true
}

fn load_fixture(rel: &str) -> Option<Vec<u8>> {
    let path = fixture_dir().join(rel);
    if !path.exists() {
        skip(&format!(
            "fixture missing at {} — regenerate via the sibling \
             `export_*.py` in that directory under the ExecuTorch venv.",
            path.display()
        ));
        return None;
    }
    match std::fs::read(&path) {
        Ok(b) => Some(b),
        Err(e) => {
            skip(&format!("failed to read {}: {e}", path.display()));
            None
        }
    }
}

/// Identity smoke against `Some(Delegate::Coreml)`. Runs to completion
/// and returns the observed output payload for comparison.
fn run_identity(bytes: Vec<u8>, delegate: Option<runtime::Delegate>) -> Vec<f32> {
    use runtime::HostSession;
    let mut table = ResourceTable::new();
    let mut ctx = ExecutorchRuntimeCtx {
        table: &mut table,
        tvm_host: None,
        cache: None,
    };
    let session = ctx
        .load(bytes, delegate)
        .expect("no wasmtime trap")
        .expect("identity fixture loads under either delegate arm");
    let payload: Vec<f32> = vec![1.0, 2.0, 3.0, 4.0];
    let input = runtime::NamedTensor {
        name: "input_0".to_string(),
        value: runtime::Tensor {
            shape: vec![1, 4],
            data: runtime::TensorData::Float32(payload),
        },
    };
    let outputs = ctx
        .run(
            wasmtime::component::Resource::new_borrow(session.rep()),
            "forward".to_string(),
            vec![input],
        )
        .expect("no trap")
        .expect("identity run succeeds under either delegate arm");
    ctx.drop(session).expect("HostSession::drop must not trap");
    match &outputs[0].value.data {
        runtime::TensorData::Float32(v) => v.clone(),
        other => panic!("identity output must be f32, got {other:?}"),
    }
}

fn load_and_drop_mobilenet_coreml(bytes: Vec<u8>, delegate: Option<runtime::Delegate>) {
    use runtime::HostSession;
    let mut table = ResourceTable::new();
    let mut ctx = ExecutorchRuntimeCtx {
        table: &mut table,
        tvm_host: None,
        cache: None,
    };
    let session = ctx
        .load(bytes, delegate)
        .expect("no wasmtime trap")
        .expect("mobilenet_v2_coreml fixture loads under either delegate arm");
    ctx.drop(session).expect("HostSession::drop must not trap");
}

#[test]
fn coreml_delegate_on_unpartitioned_pte_is_a_safe_noop() {
    if !env_ready() {
        return;
    }
    let Some(bytes) = load_fixture("identity.pte") else {
        return;
    };
    let expected: Vec<f32> = vec![1.0, 2.0, 3.0, 4.0];
    let out = run_identity(bytes, Some(runtime::Delegate::Coreml));
    assert_eq!(
        out, expected,
        "identity fixture must preserve values bit-identically even when \
         the caller asks for CoreML — the .pte has no CoreML partition, \
         so the delegate map is a documented no-op"
    );
}

#[test]
fn coreml_delegate_load_path_is_symmetric_on_partitioned_pte() {
    if !env_ready() {
        return;
    }
    let Some(bytes) = load_fixture("mobilenet_v2_coreml.pte") else {
        return;
    };
    load_and_drop_mobilenet_coreml(bytes.clone(), None);
    load_and_drop_mobilenet_coreml(bytes, Some(runtime::Delegate::Coreml));
}
