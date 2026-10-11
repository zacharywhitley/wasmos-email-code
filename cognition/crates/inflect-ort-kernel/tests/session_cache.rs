//! Smoke test for the session cache extracted into this crate.
//! Exercises the name-keyed cache without wiring the wasm boundary —
//! this crate is native-only, so there's no build to gate against.
//!
//! No real ONNX bytes involved: the test just proves the cache tracks
//! and reports names correctly, and that `load` for a nonexistent
//! directory surfaces the expected `model-not-found` variant. Full
//! encoder/decoder coverage lives in the host-side integration test
//! at `crates/inflect-component-host/tests/e2e.rs` (the historical
//! `crates/inflect-component-wasmos-host/tests/e2e.rs` sibling was
//! retired in the Q3 dep-discipline revisit); there is no reason to
//! duplicate it here.

use inflect_ort_kernel::{GenericInferenceError, SessionCache};

#[test]
fn cache_reports_root_it_was_built_with() {
    let dir = std::env::temp_dir().join("inflect-ort-kernel-test-root-only");
    let cache = SessionCache::new(dir.clone());
    assert_eq!(cache.root(), dir.as_path());
    assert!(cache.loaded_names().is_empty());
}

#[test]
fn load_from_nonexistent_dir_returns_model_not_found() {
    // Guaranteed nonexistent path — the cache surfaces the error as
    // `model-not-found` per the interface contract, with the underlying
    // I/O reason preserved in the payload string.
    let bogus = std::path::PathBuf::from("/definitely/not/a/real/path/inflect-nano");
    let mut cache = SessionCache::new(bogus);
    let err = cache
        .load("inflect-nano")
        .expect_err("load from nonexistent dir must fail");
    match err {
        GenericInferenceError::ModelNotFound(msg) => {
            assert!(
                msg.contains("inflect-nano"),
                "error message should include the model name; got {msg}"
            );
        }
        other => panic!("expected ModelNotFound, got {other:?}"),
    }
    assert!(
        cache.loaded_names().is_empty(),
        "failed load must not leave a cached entry"
    );
}
