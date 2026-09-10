//! ADR-0029 Phase 5.3 preview3-Value fixture check.
//!
//! Drives the componentized `wasmos-runtime-fixture-p3` guest
//! (`runtime/fixtures-p3/`) through the abstraction's
//! `Instance::call_export` and asserts the returned `Value` shape
//! carries through wit-bindgen 0.60's canonical-ABI marshalling
//! cleanly. Sibling to the WAT-based `call_export_add_returns_sum`
//! smoke — same v48-adapter surface, real cargo-built preview3-shaped
//! artefact.
//!
//! ## Skip discipline
//!
//! The fixture is not built as part of `cargo build --workspace` —
//! it's a `[workspace.exclude]`-d crate built via the bare-cargo +
//! `wasm-tools component new` pipeline (see
//! `runtime/fixtures-p3/src/lib.rs` docstring for the build recipe,
//! or the `build-fixture-p3` justfile recipe). When the built
//! `.component.wasm` isn't on disk, the test skips cleanly rather
//! than failing — same shape as
//! `runtime/conformance/src/checks/cargo_component_fixture.rs`.

use bytes::Bytes;

use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, RuntimeConfig, Value};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

fn fixture_path() -> std::path::PathBuf {
    // Walk up from the v48 crate's CARGO_MANIFEST_DIR
    // (runtime/wasmtime/v48/) to the workspace root, then into
    // runtime/fixtures-p3/. Absolute-path form so this is
    // insensitive to the caller's cwd.
    let mut p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop();
    p.pop();
    p.pop();
    p.push("runtime/fixtures-p3/wasmos_runtime_fixture_p3.component.wasm");
    p
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preview3_val_shapes_round_trip_via_v48() {
    let fixture = fixture_path();
    if !fixture.exists() {
        eprintln!(
            "skipping: fixture not built at {}. Run \
             `just build-fixture-p3` (or the recipe in \
             runtime/fixtures-p3/src/lib.rs docstring).",
            fixture.display()
        );
        return;
    }

    let bytes = Bytes::from(std::fs::read(&fixture).expect("read fixture wasm"));

    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("fixture-p3".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile fixture-p3");

    let mut instance = runtime
        .instantiate(
            &component,
            ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed()),
        )
        .await
        .expect("instantiate fixture-p3");

    // -----------------------------------------------------------------
    // prime-ordinals — Value::List + Value::Tuple + Value::String + Value::U32
    // -----------------------------------------------------------------
    let results = instance
        .call_export("prime-ordinals", &[])
        .await
        .expect("call prime-ordinals");

    let expected = Value::List(vec![
        Value::Tuple(vec![Value::String("two".into()), Value::U32(1)]),
        Value::Tuple(vec![Value::String("three".into()), Value::U32(2)]),
        Value::Tuple(vec![Value::String("five".into()), Value::U32(3)]),
    ]);
    assert_eq!(
        results,
        vec![expected],
        "prime-ordinals returned unexpected shape — did the v48 \
         Value::List/Value::Tuple/Value::String/Value::U32 marshal \
         paths regress?"
    );

    // -----------------------------------------------------------------
    // answered-future — Value::Future { store_id, handle_id }
    // -----------------------------------------------------------------
    let results = instance
        .call_export("answered-future", &[])
        .await
        .expect("call answered-future");
    match results.as_slice() {
        [
            Value::Future {
                store_id: _,
                handle_id: _,
            },
        ] => {
            // Shape-check only: `store_id` and `handle_id` are
            // adapter-internal opaque handles (see
            // `runtime/wasmtime/v48/src/host_state.rs::register_future`).
            // Either can legitimately be 0 for the first-registered
            // future on a fresh store; the invariant that matters
            // is the outer variant.
        }
        other => panic!(
            "answered-future returned unexpected shape {other:?} — \
             expected [Value::Future {{ … }}]"
        ),
    }

    // -----------------------------------------------------------------
    // short-stream — Value::Stream { store_id, handle_id }
    // -----------------------------------------------------------------
    let results = instance
        .call_export("short-stream", &[])
        .await
        .expect("call short-stream");
    match results.as_slice() {
        [
            Value::Stream {
                store_id: _,
                handle_id: _,
            },
        ] => {
            // Shape-check only — same rationale as `answered-future`
            // above.
        }
        other => panic!(
            "short-stream returned unexpected shape {other:?} — \
             expected [Value::Stream {{ … }}]"
        ),
    }
}
