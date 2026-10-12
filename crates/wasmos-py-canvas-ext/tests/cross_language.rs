//! Two-layer architecture CAPSTONE: Rust guest and Python guest
//! consume the same Canvas 2D WIT contract through different Layer-1
//! adapters and produce IDENTICAL op sequences against one Rust-side
//! `CanvasRecorder`.
//!
//! The architectural claim is: ONE Rust provider, ONE WIT, N
//! language runtimes. Validated by running both guests, draining
//! the recorder's op log after each, normalizing the (per-invocation
//! monotonic) `rep` field, and asserting equality.

use std::path::PathBuf;

use wasmos_canvas_recorder::CanvasOp;
use wasmos_py_canvas_ext::{
    decode_run_result, default_py_canvas_core_wasm, default_rust_guest_wasm, python_wasi_env,
    sandboxed_wasi, CanvasHost,
};

fn cpython_root() -> PathBuf {
    PathBuf::from("/Users/zacharywhitley/git/sapera/deps/cpython-3.14")
}

fn python_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("python")
}

/// Strip the (rep) field from every op so sequences from distinct
/// invocations can be compared. The recorder's `alloc_rep` is
/// monotonic across the process; what matters for the architectural
/// claim is the SHAPE of the sequence, not the specific handle id.
fn normalize_ops(ops: &[CanvasOp]) -> Vec<String> {
    ops.iter()
        .map(|op| match op {
            CanvasOp::OpenContext { .. } => "open".to_string(),
            CanvasOp::SetFillStyle { value, .. } => format!("set-fill-style({value:?})"),
            CanvasOp::SetStrokeStyle { value, .. } => format!("set-stroke-style({value:?})"),
            CanvasOp::SetLineWidth { value, .. } => format!("set-line-width({value})"),
            CanvasOp::ClearRect { x, y, w, h, .. } => format!("clear-rect({x},{y},{w},{h})"),
            CanvasOp::FillRect { x, y, w, h, .. } => format!("fill-rect({x},{y},{w},{h})"),
            CanvasOp::StrokeRect { x, y, w, h, .. } => format!("stroke-rect({x},{y},{w},{h})"),
            CanvasOp::BeginPath { .. } => "begin-path".to_string(),
            CanvasOp::MoveTo { x, y, .. } => format!("move-to({x},{y})"),
            CanvasOp::LineTo { x, y, .. } => format!("line-to({x},{y})"),
            CanvasOp::Stroke { .. } => "stroke".to_string(),
            CanvasOp::DropContext { .. } => "drop".to_string(),
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_layer_pilot_rust_and_python_match() {
    let rust_wasm = match default_rust_guest_wasm() {
        Some(p) => p,
        None => {
            eprintln!(
                "[skip] rust guest wasm not built — \
                 run `cd crates/wasmos-canvas-recorder/tests/guest && \
                 cargo build --release --target wasm32-wasip2`"
            );
            return;
        }
    };
    let py_wasm = match default_py_canvas_core_wasm() {
        Some(p) => p,
        None => {
            eprintln!(
                "[skip] py-canvas-core wasm not built — \
                 run `bash crates/wasmos-py-canvas-ext/scripts/build-wasmos-py-canvas-core.sh`"
            );
            return;
        }
    };
    if !cpython_root().exists() {
        eprintln!("[skip] Sapera CPython tree not present");
        return;
    }

    // ------------------------------------------------------------------
    // Run A — Rust guest. Minimal sandboxed WASI (the guest doesn't
    // need preopens or env).
    // ------------------------------------------------------------------
    let host = CanvasHost::new().await.expect("host up");
    let recorder = host.recorder();

    let rust_component = host
        .compile_from_path(&rust_wasm)
        .await
        .expect("compile rust guest");
    let mut rust_inst = host
        .instantiate(&rust_component, sandboxed_wasi())
        .await
        .expect("instantiate rust guest");
    let rv = rust_inst.call_export("run", &[]).await.expect("rust run");
    let count = decode_run_result(&rv).expect("decode rust run");
    assert_eq!(count, 10, "rust guest issued 10 drawing ops");

    let rust_ops = normalize_ops(&recorder.ops());
    assert!(
        !rust_ops.is_empty(),
        "rust guest produced no recorded ops"
    );
    recorder.clear();

    // ------------------------------------------------------------------
    // Run B — Python guest. The CPython component embeds
    // `_wasmos_canvas_cap`; `python/tests/pilot_draw.py` runs the
    // Layer-2 `wasmos.canvas` module through the EXACT same drawing
    // sequence as the Rust guest.
    // ------------------------------------------------------------------
    let py_component = host
        .compile_from_path(&py_wasm)
        .await
        .expect("compile py guest");
    let (wasi, stdout_cap, stderr_cap) = python_wasi_env(
        cpython_root(),
        python_root(),
        "/pytests/tests/pilot_draw.py",
    );
    let mut py_inst = host
        .instantiate(&py_component, wasi)
        .await
        .expect("instantiate py guest");
    let py_outcome = py_inst.call_export("wasi:cli/run@0.2.0#run", &[]).await;
    // CLI exits via wasi:cli/exit#exit(ok); exit:0 is success.
    match py_outcome {
        Ok(_) => {}
        Err(e) => {
            let s = format!("{e}");
            if !(s.contains("wasi exit: 0") || s.contains("exit: 0)")) {
                let out = String::from_utf8_lossy(&stdout_cap.lock().unwrap()).to_string();
                let err = String::from_utf8_lossy(&stderr_cap.lock().unwrap()).to_string();
                panic!("python guest failed: {s}\nSTDOUT:\n{out}\nSTDERR:\n{err}");
            }
        }
    }

    let py_ops = normalize_ops(&recorder.ops());
    assert!(!py_ops.is_empty(), "python guest produced no recorded ops");

    // The architectural claim: two independently-written guests, one
    // Rust-shaped, one Python-shaped (via Layer-2 wrapping Layer-1),
    // produce IDENTICAL op sequences against the shared recorder.
    assert_eq!(
        rust_ops, py_ops,
        "op sequences diverge between Rust and Python guests\n\
         RUST: {rust_ops:#?}\n\
         PYTH: {py_ops:#?}",
    );
}
