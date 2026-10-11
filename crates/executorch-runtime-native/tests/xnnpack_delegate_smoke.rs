//! §7 item 4 — XNNPACK delegate smoke test.
//!
//! Two shapes:
//!
//! - **`xnnpack_delegate_on_unpartitioned_pte_is_a_safe_noop`** —
//!   loads `identity.pte` (no XNNPACK partition) with
//!   `Some(Delegate::Xnnpack)`, runs it, asserts byte-identical output.
//!   Regression-guards the documented `LoadBackendOptionsMap` semantic
//!   (map is a filter, not a switch — see the WIT `delegate` docstring
//!   and the arm comments in `native/backend_options.rs`): the delegate
//!   map applied to a fixture with nothing to partition must not
//!   corrupt the identity round-trip.
//!
//! - **`xnnpack_delegate_load_path_is_symmetric_on_partitioned_pte`** —
//!   dual-load `mobilenet_v2.pte` (genuinely XNNPACK-partitioned —
//!   `export_mobilenet_v2.py` threads `XnnpackPartitioner()` through
//!   `to_edge_transform_and_lower`) with `None` vs
//!   `Some(Delegate::Xnnpack)` and asserts BOTH `HostSession::load`
//!   calls succeed. The load-time delegate wire is what
//!   `build_backend_options` produces + threads into `Module::load`;
//!   whether the `run` side actually delegates depends on whether the
//!   XNNPACK backend is statically linked into the process. **Not
//!   linked in `executorch-sys` 0.12**: no `xnnpack` feature exists —
//!   `Backend XnnpackBackend is not registered` shows in stderr, and
//!   `execute()` returns `NotFound`. The "produces identical results"
//!   clause of §7 item 4 therefore stays deferred until executorch-sys
//!   grows a backend-linking feature; this test locks in the invariant
//!   the current build CAN prove: the load wire is byte-transparent
//!   through both delegate arms.
//!
//! # Skip discipline
//!
//! Mirrors `identity_smoke.rs` and `session_cache_hit.rs`:
//! `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` unset OR the required fixture
//! missing → prints `test skipped:` and returns Ok. Both preconditions
//! met → runs the real load(-and-execute) cycle against ExecuTorch
//! C++ 1.4.0.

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

/// Env-gate check. `true` iff the ExecuTorch link env is set.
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

/// Load a fixture file or `None` if absent (skip-signal).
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

/// Run identity once and return the observed output payload. Panics
/// on any load/run failure so the caller can compare byte-identical
/// against the sibling call.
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

/// Run mobilenet_v2 with the given delegate arm against a
/// deterministic zero input and return the observed 1000-logit
/// output. Now that `build.rs` links `libxnnpack_backend.a` +
/// transitive deps (executorch-sys 0.12 doesn't; see this crate's
/// `build.rs` head comment), execution against a partitioned
/// fixture succeeds.
fn run_mobilenet(bytes: Vec<u8>, delegate: Option<runtime::Delegate>) -> Vec<f32> {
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
        .expect("mobilenet_v2 fixture loads under either delegate arm");
    // ImageNet-standard shape [1, 3, 224, 224], all zeros. Any two
    // invocations with the same input and same partitioning must
    // agree byte-for-byte — XNNPACK's kernels are deterministic on
    // fp32 (no atomic reductions).
    let payload: Vec<f32> = vec![0.0; 3 * 224 * 224];
    let input = runtime::NamedTensor {
        name: "input_0".to_string(),
        value: runtime::Tensor {
            shape: vec![1, 3, 224, 224],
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
        .expect("mobilenet_v2 forward on a well-shaped zero tensor succeeds");
    ctx.drop(session).expect("HostSession::drop must not trap");
    match &outputs[0].value.data {
        runtime::TensorData::Float32(v) => v.clone(),
        other => panic!("mobilenet_v2 output must be f32 logits, got {other:?}"),
    }
}

/// (a) `Some(Delegate::Xnnpack)` on a fixture with no XNNPACK
/// partition (identity.pte) must be a safe no-op AND must not
/// corrupt the byte-transparent identity output.
///
/// This is a documented `LoadBackendOptionsMap` semantic (map is a
/// filter, not a switch — see the WIT `delegate` docstring). The
/// value of testing it: catches any accidental "delegate=Some means
/// force-partition" regression that would trip execution-failed on
/// an unpartitioned .pte.
#[test]
fn xnnpack_delegate_on_unpartitioned_pte_is_a_safe_noop() {
    if !env_ready() {
        return;
    }
    let Some(bytes) = load_fixture("identity.pte") else {
        return;
    };
    let expected: Vec<f32> = vec![1.0, 2.0, 3.0, 4.0];
    let out = run_identity(bytes, Some(runtime::Delegate::Xnnpack));
    assert_eq!(
        out, expected,
        "identity fixture must preserve values bit-identically even when \
         the caller asks for Xnnpack — the .pte has no XNNPACK partition, \
         so the delegate map is a documented no-op"
    );
}

/// (b) Dual-load a genuinely XNNPACK-partitioned `.pte` with
/// `None` vs `Some(Delegate::Xnnpack)` and assert the 1000-logit
/// outputs match bit-identically. This is the §7 spec's "produces
/// identical results" clause: the delegate wire must be
/// byte-transparent through the real XNNPACK code path.
///
/// mobilenet_v2.pte was exported via
/// `to_edge_transform_and_lower(exported, partitioner=[XnnpackPartitioner()])`
/// (see `~/git/cognition-models/mobilenet-v2-executorch/export_mobilenet_v2.py`)
/// — so both arms exercise the XNNPACK code path. The `None` arm
/// falls back to the .pte's baked partitioning (which IS XNNPACK),
/// so what we're really testing is: does routing through
/// `build_backend_options` alter the numeric output? Answer must
/// be no — the `LoadBackendOptionsMap` we build has an empty options
/// list (no `num_threads` / profiling / precision overrides, see
/// `native/backend_options.rs`), so both arms drive identical
/// configuration through the same partition.
///
/// The backend-link plumbing that unblocks this test lives in this
/// crate's `build.rs` (executorch-sys 0.12 doesn't emit those link
/// flags; see that build.rs's head comment).
#[test]
fn xnnpack_delegate_produces_identical_results_on_partitioned_pte() {
    if !env_ready() {
        return;
    }
    let Some(bytes) = load_fixture("mobilenet_v2.pte") else {
        return;
    };
    let out_none = run_mobilenet(bytes.clone(), None);
    let out_xnn = run_mobilenet(bytes, Some(runtime::Delegate::Xnnpack));
    assert_eq!(
        out_none.len(),
        1000,
        "mobilenet_v2 outputs 1000 ImageNet logits — got {} instead",
        out_none.len()
    );
    assert_eq!(
        out_none.len(),
        out_xnn.len(),
        "None and Xnnpack arms must agree on output length"
    );
    // Bit-exact equality: XNNPACK kernels are deterministic on fp32,
    // and the delegate map's empty options slice means both arms
    // drive identical partition configuration. Any divergence here
    // would indicate the delegate map is smuggling non-empty options
    // past the empty-slice guarantee.
    assert_eq!(
        out_none, out_xnn,
        "None and Some(Xnnpack) MUST produce byte-identical logits on \
         a partitioned .pte — divergence would indicate the delegate map \
         is smuggling non-empty options past the empty-slice guarantee"
    );
}
