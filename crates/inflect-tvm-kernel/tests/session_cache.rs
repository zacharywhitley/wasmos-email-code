//! Smoke test for the TVM session cache — mirrors
//! `inflect-ort-kernel/tests/session_cache.rs` shape-for-shape.
//!
//! No real TVM artifacts involved: the test just proves the cache
//! tracks and reports names correctly, and that `load` for a
//! nonexistent directory surfaces the expected `model-not-found`
//! variant. Full graph coverage historically lived in
//! `crates/inflect-component-wasmos-host/tests/e2e_tvm.rs`; that
//! crate was retired in the Q3 dep-discipline revisit, and a
//! `-wasmos-linked` TVM path is a documented follow-up.

use inflect_tvm_kernel::{GenericInferenceError, SessionCache};

#[test]
fn cache_reports_root_it_was_built_with() {
    let dir = std::env::temp_dir().join("inflect-tvm-kernel-test-root-only");
    let cache = SessionCache::new(dir.clone());
    assert_eq!(cache.root(), dir.as_path());
    assert!(cache.loaded_names().is_empty());
}

#[test]
fn load_from_nonexistent_dir_returns_model_not_found() {
    let bogus = std::path::PathBuf::from("/definitely/not/a/real/path/inflect-nano-tvm");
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
