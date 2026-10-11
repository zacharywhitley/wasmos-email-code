//! Feature-gated smoke coverage for TvmRtBackend. Runs only
//! with `--features tvm-rt`.
//!
//! Doesn't attempt to load a real TVM `.so` here — that needs
//! a fixture the workspace doesn't ship (TVM artifacts are
//! platform-specific, multi-MB, and typically live in the
//! sibling tvm-rt-wasm repo). What this test DOES verify:
//!
//! * `TvmRtBackend` satisfies the `Backend` trait (compile
//!   check).
//! * `TvmLlmEngine::new(TvmRtBackend::new()).inspect()` reports
//!   the TVM shape via the real backend id, distinct from
//!   NoopBackend's id.
//! * Empty artifact bytes are rejected with `InvalidInput`
//!   BEFORE reaching HostSession::load — proves the guard is
//!   in place without needing a real TVM runtime available.

#![cfg(feature = "tvm-rt")]

use cognition_llm::{engine::LlmEngine, EngineError, LoadOptions};
use cognition_tvm_llm_adapter::{
    backend::Backend, TvmLlmEngine, TvmRtBackend,
};

#[test]
fn tvm_rt_backend_satisfies_backend_trait() {
    let b = TvmRtBackend::new();
    assert_eq!(b.id(), "tvm-rt");
}

#[test]
fn tvm_rt_engine_inspect_reports_real_backend_id() {
    let e = TvmLlmEngine::new(TvmRtBackend::new());
    let info = e.inspect();
    assert!(info.id.contains("tvm-rt"), "engine id: {}", info.id);
    assert!(!info.id.contains("noop"), "must NOT be noop shape");
    assert!(info.formats.iter().any(|f| f == "application/vnd.apache.tvm-so"));
}

#[test]
fn tvm_rt_load_rejects_empty_bytes_before_touching_tvm_runtime() {
    let b = TvmRtBackend::new();
    let err = b.load(&[], &LoadOptions::default()).unwrap_err();
    match err {
        EngineError::InvalidInput(msg) => {
            assert!(msg.contains("empty"), "err msg: {msg}");
        }
        other => panic!("expected InvalidInput for empty artifact, got {other:?}"),
    }
}
